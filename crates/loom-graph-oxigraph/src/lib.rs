//! `loom-graph-oxigraph` — `GraphStore` over a native in-memory `oxigraph::store::Store`.
//!
//! Ports `app/loom_graph.py` verbatim in semantics: the read-only SPARQL clamp
//! (`_FORBIDDEN` / `_READ_FORM` / LIMIT injection / row cap), the
//! `rdfs:label`/`skos:prefLabel`/`ngm:title` CONTAINS label search, and the
//! `_term_str` decoration-stripping — the last collapses into typed term
//! matching now that oxigraph hands back typed `QueryResults`.
//!
//! INVARIANT (DDD BC24 I11): the Loom serves the PUBLISHED ONTOLOGY ONLY. `load`
//! bulk-loads a hard-coded allowlist — `ontology.ttl` + `ontology-inferred.ttl`
//! — never a glob, so the working graph can never be loaded by accident.
//!
//! Fail-open: an absent or failed store constructs fine, reports
//! `status().available == false`, and returns `LoomError::GraphUnavailable` from
//! `query`/`search_labels` so the façade degrades to lexical — it never panics.
//!
//! BOUNDED WORK: the LIMIT clamp and the row cap bound what a query RETURNS,
//! not what it computes (a COUNT or an ORDER BY over a cross product still
//! evaluates in full). So every query also runs
//!
//! - on a thread of its own, never on an async worker, so a slow query cannot
//!   stall chat or the other tools. The thread has a large stack
//!   ([`QUERY_STACK_BYTES`]): the parser and the evaluator recurse as deep as
//!   a query nests, and an overflow aborts the whole process. A query is also
//!   capped at [`MAX_QUERY_BYTES`] and [`MAX_NESTING`] bracket levels before
//!   anything parses it;
//! - holding one of [`QueryLimits::max_concurrent`] slots, so only that many
//!   evaluate at once. Label search has as many slots of its own: its query is
//!   fixed and stops promptly, and caller-written SPARQL that is slow to stop
//!   must not be able to take label search down with it;
//! - against one deadline ([`QueryLimits::timeout`]) covering the wait for a
//!   slot and the evaluation. At the deadline the caller gets
//!   `LoomError::QueryTimeout` and the evaluator's cancellation token is set.
//!   The same happens when the caller goes away (the future is dropped).
//!
//! The evaluator checks the token each time it reads a quad from the store, so
//! a cancelled query stops at its next read and frees its slot. Work done
//! between two reads, or with no read at all, is not interruptible. The
//! shapes measured to do unbounded work there are refused before they start
//! ([`shape`]): a cross product of three or more unrelated pattern groups,
//! many rows built from `VALUES` alone, a computed string fed back into
//! itself, a large value built and kept for every row, and many function
//! calls over long strings. For the rest (sorting a large buffered result, a join that
//! collects a large side) the slot cap is the bound: a query that is slow to
//! stop keeps its slot until it does.
//!
//! KNOWN GAP. Memory is bounded only indirectly, by how much a query can
//! collect before its deadline, and a sort already under way cannot be
//! stopped. Measured on the 282k-triple closure with `SELECT ?a ?d WHERE
//! { ?a ?b ?c . ?d ?e ?f } ORDER BY ?c ?f`: with a 0.5 s deadline the process
//! peaked at 0.8 GB and the slot came back 7.4 s after the caller was
//! answered; with a 10 s deadline it peaked at 10 GB and the slot was still
//! held 60 s later. The caller was answered on time in both, and the façade
//! stayed responsive; what such a query can still do is hold a SPARQL slot and
//! memory for minutes. At the measured rate of about 1 GB per second per
//! query, the defaults (5 s, two slots) put the worst case near 10 GB; that
//! figure is an estimate from the two runs above, not a third measurement.
//!
//! The guard has been broken three times by review, each time by a shape no
//! rule named, and is best read as a limit on amplification rather than a
//! proof. The bound that does not depend on naming shapes is to evaluate in
//! a child process with a memory limit, killed at the deadline. That is not
//! built.

#![allow(clippy::missing_errors_doc)]
#![allow(clippy::missing_panics_doc)]
#![allow(clippy::module_name_repetitions)]
#![allow(clippy::must_use_candidate)]
#![allow(clippy::doc_markdown)]

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use oxigraph::io::{RdfFormat, RdfParser};
use oxigraph::model::vocab::rdf;
use oxigraph::model::{BlankNode, Literal, NamedNode, NamedOrBlankNode, Quad, Term};
use oxigraph::sparql::{CancellationToken, QueryEvaluationError, QueryResults, SparqlEvaluator};
use oxigraph::store::Store;
use regex::Regex;
use sha2::{Digest, Sha256};
use tokio::sync::{oneshot, Semaphore};
use tokio::time::Instant;

use loom_domain::{
    GraphStatus, GraphStore, Iri, LabelHit, LoomError, RejectedStatement, SparqlResult,
};

pub mod shape;

/// The DDD BC24 I11 published-ontology allowlist. NEVER a glob.
const ALLOWLIST: [&str; 2] = ["ontology.ttl", "ontology-inferred.ttl"];

/// The most statements (citation annotations on [`DROPPABLE_OBJECT_PREDICATES`],
/// and the statements of axiom annotations dropped with them) a bundle may lose
/// to invalid terms before the whole graph is refused instead: a handful of bad
/// values is a page to fix, more is a broken producer, and a gutted graph must
/// not be served as the corpus. A statement not on the allowlist refuses the
/// graph whatever this allows; the rule is on [`OxigraphStore::load`].
pub const MAX_REJECTED_STATEMENTS: usize = 64;
/// How many rejected statements are named in the status (the count is exact).
const REJECTED_SAMPLES: usize = 8;
/// Statements inserted per store transaction while loading.
const LOAD_CHUNK: usize = 50_000;

/// `owl:annotatedTarget`, the one `owl:` predicate whose statement may be left
/// out, and only as part of an axiom annotation dropped as a unit.
const OWL_ANNOTATED_TARGET: &str = "http://www.w3.org/2002/07/owl#annotatedTarget";
/// `owl:annotatedProperty`, naming the property an axiom annotation qualifies.
const OWL_ANNOTATED_PROPERTY: &str = "http://www.w3.org/2002/07/owl#annotatedProperty";
/// `owl:annotatedSource`, naming the subject an axiom annotation qualifies.
const OWL_ANNOTATED_SOURCE: &str = "http://www.w3.org/2002/07/owl#annotatedSource";
/// `owl:Axiom`, the class of an axiom annotation node.
const OWL_AXIOM: &str = "http://www.w3.org/2002/07/owl#Axiom";

/// The ONLY predicates whose statement may be left out when its object is an
/// invalid IRI (or a literal with an invalid language tag). Every other
/// statement with an invalid term, in any position, refuses the whole graph:
/// the rule is an allowlist, so a predicate nobody has thought about fails
/// closed instead of being dropped silently.
///
/// Each entry is justified by the real data. Classifying the bundle that
/// ontomark 0.16.0 builds from visionGraph (the version production uses; 504,199
/// triples) found exactly one statement the lenient parser reads with an invalid
/// term: a `dcterms:source` object, a URL with an unencoded `[`. A build of the
/// next ontomark release has none.
///
/// - `dcterms:source` (`dc:source` in the Turtle prefixes): a citation URL on a
///   class. A bad one costs the class one citation, not its structure, status,
///   hierarchy or visibility. It is the only predicate the real data needs.
///
/// Not listed, deliberately: `skos:broader`, `vc:isPartOf`, `vc:hasPart` and the
/// other edges (leaving one out removes a hierarchy or part-of edge, 4,074,
/// 3,684 and 22,709 of them in the real data), `prov:wasDerivedFrom`,
/// `prov:wasRevisionOf` and the status predicates (a missing deprecation trail
/// serves a class as live), and `rdfs:seeAlso`, `vc:sourceLocator`,
/// `vc:sourceRel` and `vc:sourceAt`: none of them has an invalid IRI object in
/// the real data, and the three `vc:source*` predicates carry literals. If a
/// producer starts to emit one with an IRI object, the graph is refused and the
/// list is the place to argue for it.
pub const DROPPABLE_OBJECT_PREDICATES: [&str; 1] = ["http://purl.org/dc/terms/source"];

/// The predicates of the citation detail an axiom annotation on a listed
/// predicate carries (`vc:sourceLocator`, `vc:sourceRel`, `vc:sourceAt`: where
/// in the source, and in what relation). They are literals, so they never need
/// to be on [`DROPPABLE_OBJECT_PREDICATES`]; they are listed only so that an
/// axiom annotation of a bad `dcterms:source` URL may be left out as a unit
/// (see [`axiom_closure`]) and an annotation that also carries anything else
/// (a supersession reason, a status) is not.
const CITATION_DETAIL_PREDICATES: [&str; 3] = [
    "https://narrativegoldmine.com/ns/v1#sourceLocator",
    "https://narrativegoldmine.com/ns/v1#sourceRel",
    "https://narrativegoldmine.com/ns/v1#sourceAt",
];

/// `LOOM_SPARQL_LIMIT` default — the LIMIT injected on an un-LIMITed SELECT.
const DEFAULT_LIMIT: usize = 10_000;
/// `LOOM_SPARQL_MAX_ROWS` default — the server-side row cap (truncation flag).
const DEFAULT_MAX_ROWS: usize = 10_000;

/// `LOOM_SPARQL_TIMEOUT_MS` default — the deadline for one query, queueing
/// included. Kept short because it is also the memory bound: a query that
/// buffers (ORDER BY over a large product) was measured collecting about 1 GB
/// a second on the 282k-triple closure.
const DEFAULT_TIMEOUT_MS: usize = 5_000;
/// `LOOM_SPARQL_MAX_CONCURRENT` default — queries evaluating at once, counting
/// any that were stopped but have not yet let go.
const DEFAULT_MAX_CONCURRENT: usize = 2;

/// The longest query served, in bytes. Ordinary queries are a few hundred;
/// the cap bounds what the guard and the parser can be made to chew on.
pub const MAX_QUERY_BYTES: usize = 32 * 1024;

/// The deepest nesting of `{`, `(` and `[` served. Every recursive rule of
/// the SPARQL grammar passes through one of them.
pub const MAX_NESTING: usize = 64;

/// The stack of a query thread. The parser was measured overflowing a 2 MiB
/// stack at about 1,000 nested groups, and a long flat chain of joins parses
/// into a tree as deep as it is long, which the optimiser and the evaluator
/// then walk. The pages are only committed as they are touched.
pub const QUERY_STACK_BYTES: usize = 256 * 1024 * 1024;

/// The bounds one [`OxigraphStore`] puts on every query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueryLimits {
    /// The LIMIT injected on a SELECT that carries none.
    pub default_limit: usize,
    /// The most rows returned; a longer result is cut and flagged `truncated`.
    pub max_rows: usize,
    /// The deadline for one query: the wait for a slot plus the evaluation.
    pub timeout: Duration,
    /// How many queries may evaluate at once. At least one.
    pub max_concurrent: usize,
}

impl Default for QueryLimits {
    fn default() -> Self {
        Self {
            default_limit: DEFAULT_LIMIT,
            max_rows: DEFAULT_MAX_ROWS,
            timeout: Duration::from_millis(DEFAULT_TIMEOUT_MS as u64),
            max_concurrent: DEFAULT_MAX_CONCURRENT,
        }
    }
}

impl QueryLimits {
    /// Read the limits from `LOOM_SPARQL_LIMIT`, `LOOM_SPARQL_MAX_ROWS`,
    /// `LOOM_SPARQL_TIMEOUT_MS` and `LOOM_SPARQL_MAX_CONCURRENT`. An unset,
    /// unparseable or zero timeout or slot count takes its default: neither
    /// bound can be switched off.
    pub fn from_env() -> Self {
        let positive = |key, default| match env_usize(key, default) {
            0 => default,
            n => n,
        };
        Self {
            default_limit: env_usize("LOOM_SPARQL_LIMIT", DEFAULT_LIMIT),
            max_rows: env_usize("LOOM_SPARQL_MAX_ROWS", DEFAULT_MAX_ROWS),
            timeout: Duration::from_millis(
                positive("LOOM_SPARQL_TIMEOUT_MS", DEFAULT_TIMEOUT_MS) as u64
            ),
            max_concurrent: positive("LOOM_SPARQL_MAX_CONCURRENT", DEFAULT_MAX_CONCURRENT),
        }
    }
}

/// Sets the token when dropped, so a query stops whether its caller timed out,
/// went away or simply finished.
struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

// -- the read-only clamp (regex semantics carried verbatim from loom_graph.py) --

fn forbidden_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(INSERT|DELETE|LOAD|CLEAR|DROP|CREATE|COPY|MOVE|ADD|SERVICE)\b").unwrap()
    })
}

/// Whether masked query text holds a write or `SERVICE` keyword used as a
/// keyword. A word spelt like one is a name, not an operation, when it is a
/// variable (`?add`, `$drop`), a prefix label (`add:`), or the local part of
/// a prefixed name (`c:Service`): the character before it is `?`, `$` or
/// `:`, or the one after it is `:`. The `regex` crate has no look-around, so
/// those neighbours are checked here.
fn has_forbidden_keyword(code: &str) -> bool {
    forbidden_re().find_iter(code).any(|m| {
        let before = code[..m.start()].chars().next_back();
        let after = code[m.end()..].chars().next();
        !matches!(before, Some('?' | '$' | ':')) && after != Some(':')
    })
}

fn read_form_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\b(SELECT|ASK|CONSTRUCT|DESCRIBE)\b").unwrap())
}

fn limit_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\bLIMIT\s+\d+").unwrap())
}

/// A SELECT whose first *effective* keyword is SELECT — i.e. SELECT after any
/// leading SPARQL prologue (BASE/PREFIX declarations, `#` comments, whitespace).
///
/// DELIBERATE DIVERGENCE FROM PYTHON (audit finding 3, better-than-parity): the
/// Python clamp anchors on `re.match(r"\s*SELECT")`, so a leading `PREFIX` block
/// slips a SELECT past LIMIT injection and evaluates unbounded until the row cap.
/// The LIMIT clamp is a SECURITY control, not a parity feature, so we consume the
/// prologue and inject for those SELECTs too. ASK/CONSTRUCT/DESCRIBE (whose first
/// effective keyword is not SELECT) still do not match.
fn leading_select_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?is)^\s*(?:(?:BASE\s+<[^>]*>|PREFIX\s+[^\s:]*:\s*<[^>]*>|#[^\n]*\n)\s*)*SELECT",
        )
        .unwrap()
    })
}

/// Blank out everything a keyword scan must not see: string literals (`"..."`,
/// `'...'`, and their triple-quoted long forms, honouring backslash escapes),
/// IRI references (`<...>`) and `#` comments. Masked spans are replaced with
/// spaces (newlines kept), so keyword boundaries and offsets are preserved.
///
/// A `<` only opens an IRI when a `>` follows before any character that cannot
/// occur in an IRIREF (whitespace, `<"{}|^` or a backtick or backslash), so
/// the comparison operator in `FILTER(?a < ?b)` is left alone. An unterminated
/// literal is left UNMASKED, which fails closed: any keyword inside it is still seen.
fn mask_non_code(query: &str) -> String {
    mask(query, true)
}

/// [`mask_non_code`], optionally leaving IRI references as they are.
///
/// The scan is linear. A quote that finds no closing quote is remembered, so
/// the quotes after it are not each scanned to the end of the line again.
fn mask(query: &str, iris: bool) -> String {
    let chars: Vec<char> = query.chars().collect();
    // Per quote character: where a failed scan for a closing short quote
    // stopped, and whether a scan for a closing long quote has failed. Any
    // later opening quote of that kind before that point cannot close either,
    // or it would have closed the earlier one.
    let mut unclosed_before = [0_usize; 2];
    let mut unclosed_long = [false; 2];
    let mut out: Vec<char> = Vec::with_capacity(chars.len());
    let blank = |c: char| if c == '\n' { '\n' } else { ' ' };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '#' => {
                while i < chars.len() && chars[i] != '\n' {
                    out.push(' ');
                    i += 1;
                }
            }
            '"' | '\'' => {
                let long = i + 2 < chars.len() && chars[i + 1] == c && chars[i + 2] == c;
                let qlen = if long { 3 } else { 1 };
                let kind = usize::from(c == '\'');
                let known_unclosed = if long {
                    unclosed_long[kind]
                } else {
                    i < unclosed_before[kind]
                };
                let mut j = i + qlen;
                let mut end = None;
                while !known_unclosed && j < chars.len() {
                    if chars[j] == '\\' {
                        j += 2;
                        continue;
                    }
                    if chars[j] == c
                        && (!long
                            || (j + 2 < chars.len() && chars[j + 1] == c && chars[j + 2] == c))
                    {
                        end = Some(j + qlen);
                        break;
                    }
                    if !long && chars[j] == '\n' {
                        break;
                    }
                    j += 1;
                }
                if let Some(e) = end {
                    // Keep the delimiters so the shape stays a literal, blank the body.
                    out.extend(std::iter::repeat_n(c, qlen));
                    out.extend(chars[i + qlen..e - qlen].iter().map(|&x| blank(x)));
                    out.extend(std::iter::repeat_n(c, qlen));
                    i = e;
                } else {
                    if long {
                        unclosed_long[kind] = true;
                    } else if !known_unclosed {
                        unclosed_before[kind] = j.min(chars.len());
                    }
                    out.push(c);
                    i += 1;
                }
            }
            '<' if iris => {
                let mut j = i + 1;
                let mut close = None;
                while j < chars.len() {
                    let d = chars[j];
                    if d == '>' {
                        close = Some(j);
                        break;
                    }
                    if d.is_whitespace()
                        || matches!(d, '<' | '"' | '{' | '}' | '|' | '^' | '`' | '\\')
                    {
                        break;
                    }
                    j += 1;
                }
                if let Some(e) = close {
                    out.push('<');
                    out.extend(chars[i + 1..e].iter().map(|_| ' '));
                    out.push('>');
                    i = e + 1;
                } else {
                    out.push(c);
                    i += 1;
                }
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    out.into_iter().collect()
}

/// The deepest bracket nesting in masked query text. Closers that match
/// nothing are ignored, so the count never goes below zero.
fn nesting(code: &str) -> usize {
    let (mut depth, mut deepest) = (0_usize, 0_usize);
    for c in code.chars() {
        match c {
            '{' | '(' | '[' => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            '}' | ')' | ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    deepest
}

/// Reject writes/SERVICE and require a read form (ports `LoomGraph.validate`),
/// and reject a query too long or too deeply nested to parse safely. Every
/// failure is `BadQuery` (→ HTTP 400 at the router edge). Nothing here parses
/// the query, so it is safe on any stack.
pub fn validate(query: &str) -> Result<(), LoomError> {
    if query.len() > MAX_QUERY_BYTES {
        return Err(LoomError::BadQuery(format!(
            "the query is {} bytes; at most {MAX_QUERY_BYTES} are served",
            query.len()
        )));
    }
    // Keywords inside literals, IRIs and comments are data, not operations.
    let code = mask_non_code(query);
    // Counted twice, since `<` may open an IRI or be a comparison and only a
    // parse can tell: `?a<((1))&&?b>0` hides its brackets from the first
    // reading, and a `#` inside an IRI hides the rest of its line from the
    // second. A query built to fool both is still held by the length cap and
    // the query thread's stack; see `QUERY_STACK_BYTES`.
    let depth = nesting(&code).max(nesting(&mask(query, false)));
    let query = code.as_str();
    if depth > MAX_NESTING {
        return Err(LoomError::BadQuery(format!(
            "the query nests brackets {depth} deep; at most {MAX_NESTING} are served"
        )));
    }
    if has_forbidden_keyword(query) {
        return Err(LoomError::BadQuery(
            "forbidden keyword (write/SERVICE) — the Loom store is read-only".to_owned(),
        ));
    }
    if !read_form_re().is_match(query) {
        return Err(LoomError::BadQuery(
            "only SELECT/ASK/CONSTRUCT/DESCRIBE are permitted".to_owned(),
        ));
    }
    Ok(())
}

/// Inject a `LIMIT` on a SELECT that omitted one. Strengthens `LoomGraph._clamp`
/// (audit finding 3): the injection fires when the first *effective* keyword is
/// SELECT — after any leading `BASE`/`PREFIX`/comment prologue, which the Python
/// `re.match(r"\s*SELECT")` anchoring lets bypass the clamp — and only when no
/// `LIMIT n` already appears. Non-SELECT read forms are never LIMIT-injected.
pub fn clamp(query: &str, default_limit: usize) -> String {
    let code = mask_non_code(query);
    if read_form_re().is_match(&code)
        && leading_select_re().is_match(&code)
        && !limit_re().is_match(&code)
    {
        // Python: query.rstrip().rstrip(";") — trim trailing whitespace, then
        // trailing semicolons, then append the LIMIT on a fresh line.
        let trimmed = query.trim_end().trim_end_matches(';');
        format!("{trimmed}\nLIMIT {default_limit}")
    } else {
        query.to_owned()
    }
}

/// Typed replacement for Python's `_term_str` regex stripping: an IRI renders as
/// its bare address, a literal as its lexical value (datatype/lang decoration
/// dropped), a blank node as `_:id`.
fn term_str(term: &Term) -> String {
    match term {
        Term::NamedNode(n) => n.as_str().to_owned(),
        Term::Literal(l) => l.value().to_owned(),
        // Display gives `_:id`, matching pyoxigraph's `str()`. Triple terms
        // need oxigraph's `rdf-12` feature, which this build leaves off.
        other @ Term::BlankNode(_) => other.to_string(),
    }
}

fn env_usize(key: &str, default: usize) -> usize {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// The `rdfs:label` / `skos:prefLabel` / `ngm:title` CONTAINS query from
/// `LoomGraph.search`. `?p` is added to the projection (Python discarded it) so
/// the typed `LabelHit.predicate` can be populated; the WHERE is identical.
fn label_query(needle_lower: &str, limit: usize) -> String {
    let needle = esc(needle_lower);
    format!(
        "SELECT DISTINCT ?s ?p ?label WHERE {{\n  \
         ?s ?p ?label .\n  \
         FILTER(?p IN (<http://www.w3.org/2000/01/rdf-schema#label>,\n                \
         <http://www.w3.org/2004/02/skos/core#prefLabel>,\n                \
         <https://narrativegoldmine.com/ns/v1#title>))\n  \
         FILTER(CONTAINS(LCASE(STR(?label)), \"{needle}\"))\n\
         }} LIMIT {limit}"
    )
}

/// Ports `_esc`: backslash then double-quote, so the needle is a safe SPARQL
/// string literal.
fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// The `owl:versionIRI` of the `owl:Ontology` the store holds: the identity
/// the build gives the served ontology (`<ontology>/sha256-12-<hex>`, whose
/// tail is the generation's `ontology_digest`, VisionClaw ADR-2128). Only a
/// subject typed `owl:Ontology` counts, and only a named-node object. When
/// several headers name different version IRIs the store has no single
/// identity and the answer is `None`.
fn ontology_version_iri(store: &Store) -> Option<String> {
    use oxigraph::model::{NamedNodeRef, NamedOrBlankNodeRef, TermRef};
    let version = NamedNodeRef::new_unchecked("http://www.w3.org/2002/07/owl#versionIRI");
    let rdf_type = NamedNodeRef::new_unchecked("http://www.w3.org/1999/02/22-rdf-syntax-ns#type");
    let ontology = NamedNodeRef::new_unchecked("http://www.w3.org/2002/07/owl#Ontology");
    let mut found = std::collections::BTreeSet::new();
    for quad in store
        .quads_for_pattern(None, Some(version), None, None)
        .flatten()
    {
        let TermRef::NamedNode(object) = quad.object.as_ref() else {
            continue;
        };
        let subject: NamedOrBlankNodeRef<'_> = quad.subject.as_ref();
        let typed = store
            .quads_for_pattern(Some(subject), Some(rdf_type), Some(ontology.into()), None)
            .next()
            .is_some();
        if typed {
            found.insert(object.as_str().to_owned());
        }
    }
    if found.len() == 1 {
        found.pop_first()
    } else {
        None
    }
}

/// Statements left out of the graph because a term in them is invalid.
#[derive(Debug, Default)]
struct Rejections {
    count: usize,
    /// The first [`REJECTED_SAMPLES`], each naming file, subject, predicate
    /// and the reason.
    samples: Vec<String>,
    /// Every one, in full. Bounded: more than [`MAX_REJECTED_STATEMENTS`]
    /// refuses the graph, and the store is then dropped with this list.
    all: Vec<RejectedStatement>,
}

impl Rejections {
    fn push(&mut self, statement: RejectedStatement) {
        self.count += 1;
        if self.samples.len() < REJECTED_SAMPLES {
            self.samples.push(format!(
                "{}: {} {}: {}",
                statement.file, statement.subject, statement.predicate, statement.reason
            ));
        }
        self.all.push(statement);
    }
}

/// Names for the blank nodes of one file, `_:b0`, `_:b1`, ... by first
/// appearance in parse order. The parser's own labels differ from load to
/// load; parse order does not.
struct BlankLabels(HashMap<BlankNode, String>);

impl BlankLabels {
    fn of(quads: &[Quad]) -> Self {
        let mut labels = HashMap::new();
        let mut name = |b: &BlankNode| {
            let next = labels.len();
            labels
                .entry(b.clone())
                .or_insert_with(|| format!("_:b{next}"));
        };
        for quad in quads {
            if let NamedOrBlankNode::BlankNode(b) = &quad.subject {
                name(b);
            }
            if let Term::BlankNode(b) = &quad.object {
                name(b);
            }
        }
        Self(labels)
    }

    fn subject(&self, s: &NamedOrBlankNode) -> String {
        match s {
            NamedOrBlankNode::BlankNode(b) => self.0[b].clone(),
            NamedOrBlankNode::NamedNode(n) => n.to_string(),
        }
    }

    fn object(&self, o: &Term) -> String {
        match o {
            Term::BlankNode(b) => self.0[b].clone(),
            other => other.to_string(),
        }
    }

    /// The statement as one canonical N-Triples line.
    fn line(&self, quad: &Quad) -> String {
        format!(
            "{} {} {} .",
            self.subject(&quad.subject),
            quad.predicate,
            self.object(&quad.object)
        )
    }
}

/// Which term of a statement is the invalid one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Position {
    Subject,
    Predicate,
    Object,
    /// The datatype IRI of a typed literal.
    Datatype,
}

/// What the loader does with a statement carrying an invalid term.
#[derive(Debug)]
enum Treatment {
    /// Leave the statement out and count it.
    Drop,
    /// Leave out the whole axiom annotation this blank node heads, as a unit
    /// (checked by [`axiom_closure`]).
    AxiomClosure(BlankNode),
}

/// Parse one published Turtle file into `store`.
///
/// The parser runs leniently, so that a term a strict parser refuses does not
/// abort the file; every term is then checked strictly here. Syntax errors
/// still fail the file. The whole file is read before anything is inserted,
/// because whether a statement may be left out depends on the other statements
/// about the same blank node.
///
/// A statement with an invalid term is either on the drop allowlist and recorded
/// in `rejected` instead of inserted, or refuses the file; see
/// [`OxigraphStore::load`] for the rule and [`treatment`] for its code.
fn load_turtle(
    store: &Store,
    file: &str,
    reader: impl Read,
    rejected: &mut Rejections,
    digest: &mut Sha256,
) -> Result<(), String> {
    let mut quads: Vec<Quad> = Vec::new();
    let mut flagged: Vec<(usize, Position, String)> = Vec::new();
    for quad in RdfParser::from_format(RdfFormat::Turtle)
        .lenient()
        .for_reader(reader)
    {
        let quad = quad.map_err(|e| format!("{file}: {e}"))?;
        if let Some((position, why)) = invalid_term(&quad) {
            flagged.push((quads.len(), position, why));
        }
        quads.push(quad);
    }

    let mut dropped: BTreeMap<usize, String> = BTreeMap::new();
    let mut closures: HashMap<BlankNode, String> = HashMap::new();
    for (index, position, why) in &flagged {
        let quad = &quads[*index];
        match treatment(quad, *position) {
            Err(reason) => return Err(refusal(file, quad, why, &reason)),
            Ok(Treatment::Drop) => {
                dropped.insert(*index, why.clone());
            }
            Ok(Treatment::AxiomClosure(node)) => {
                dropped.insert(*index, why.clone());
                closures.insert(node, why.clone());
            }
        }
    }
    if !closures.is_empty() {
        for (node, indices) in axiom_closure(&quads, &closures).map_err(|(index, reason)| {
            refusal(
                file,
                &quads[index],
                &closures_why(&closures, &quads[index]),
                &reason,
            )
        })? {
            let why = format!(
                "left out with its axiom annotation, whose owl:annotatedTarget is invalid: {}",
                closures[&node]
            );
            for index in indices {
                dropped.entry(index).or_insert_with(|| why.clone());
            }
        }
    }

    let labels = BlankLabels::of(&quads);
    digest.update(format!("# {file}\n"));
    let mut chunk = Vec::with_capacity(LOAD_CHUNK);
    for (index, quad) in quads.into_iter().enumerate() {
        if let Some(reason) = dropped.get(&index) {
            rejected.push(RejectedStatement {
                file: file.to_owned(),
                subject: labels.subject(&quad.subject),
                predicate: quad.predicate.to_string(),
                object: labels.object(&quad.object),
                reason: reason.clone(),
            });
            continue;
        }
        digest.update(labels.line(&quad));
        digest.update(b"\n");
        chunk.push(quad);
        if chunk.len() == LOAD_CHUNK {
            store
                .extend(chunk.drain(..))
                .map_err(|e| format!("{file}: {e}"))?;
        }
    }
    store.extend(chunk).map_err(|e| format!("{file}: {e}"))
}

/// The refusal text for a statement that may not be left out.
fn refusal(file: &str, quad: &Quad, why: &str, because: &str) -> String {
    format!(
        "{file}: refusing the whole graph over statement {} {} {}: {why}; it may not be left \
         out because {because}",
        quad.subject, quad.predicate, quad.object
    )
}

/// The invalid-term explanation to quote when the closure of `quad`'s subject
/// is refused (the closure's own statement names it; a statement of the
/// closure that is not the invalid one quotes the invalid one).
fn closures_why(closures: &HashMap<BlankNode, String>, quad: &Quad) -> String {
    match &quad.subject {
        NamedOrBlankNode::BlankNode(b) => closures.get(b).cloned().unwrap_or_default(),
        NamedOrBlankNode::NamedNode(_) => String::new(),
    }
}

/// Decide what to do with a statement that has an invalid term, or why it must
/// refuse the graph (the `Err` text completes "it may not be left out because
/// ...").
///
/// The rule is an allowlist. A statement is left out only when its invalid term
/// is its OBJECT (an invalid IRI, or an invalid language tag on a literal), its
/// subject is a named node, and its predicate is one of
/// [`DROPPABLE_OBJECT_PREDICATES`]. The one other statement that may be left
/// out is the `owl:annotatedTarget` of an axiom annotation, and only together
/// with its whole closure ([`axiom_closure`]). Everything else refuses the
/// graph: an invalid subject, predicate or datatype, a blank-node subject, and
/// every predicate not on the list, whatever its namespace.
fn treatment(quad: &Quad, position: Position) -> Result<Treatment, String> {
    match position {
        Position::Subject => {
            return Err(
                "its subject is the invalid term, so leaving the statement out would \
                        remove a fact about that node (a class declaration, say)"
                    .to_owned(),
            )
        }
        Position::Predicate => return Err("its predicate is the invalid term".to_owned()),
        Position::Datatype => {
            return Err(
                "its literal's datatype IRI is the invalid term, and no predicate may lose \
                        a typed value to it"
                    .to_owned(),
            )
        }
        Position::Object => {}
    }
    let predicate = quad.predicate.as_str();
    if let (NamedOrBlankNode::BlankNode(node), true, Term::NamedNode(_)) = (
        &quad.subject,
        predicate == OWL_ANNOTATED_TARGET,
        &quad.object,
    ) {
        return Ok(Treatment::AxiomClosure(node.clone()));
    }
    if matches!(quad.subject, NamedOrBlankNode::BlankNode(_)) {
        return Err(
            "its subject is a blank node, so leaving the statement out would damage the \
                    structure it belongs to (a restriction, a list or an axiom)"
                .to_owned(),
        );
    }
    if DROPPABLE_OBJECT_PREDICATES.contains(&predicate) {
        return Ok(Treatment::Drop);
    }
    Err(format!(
        "its predicate <{predicate}> is not one of the citation annotations whose bad values \
         may be left out (DROPPABLE_OBJECT_PREDICATES); leaving it out could remove a \
         hierarchy, part-of, status, label or other edge the graph is meant to carry"
    ))
}

/// What a scan of the file learned about one axiom-annotation blank node.
#[derive(Default)]
struct AxiomNode {
    /// Indices of every statement whose subject is the node.
    statements: Vec<usize>,
    /// Whether one of its types is `owl:Axiom`, and another type, if any.
    is_axiom: bool,
    other_type: Option<String>,
    /// How many `owl:annotatedTarget` values there are.
    targets: usize,
    /// The `owl:annotatedProperty` values: `Some(iri)` for a named node.
    properties: Vec<Option<String>>,
    /// How many `owl:annotatedSource` values are named nodes, and how many
    /// there are in all.
    named_sources: usize,
    sources: usize,
    /// Whether some statement uses the node as its object.
    referred_to: bool,
    /// A statement of its own that is not citation detail, if any.
    foreign: Option<String>,
}

/// For each blank node in `heads`, the indices of its statements, if it is an
/// axiom annotation that may be left out as a unit; otherwise the index of its
/// `owl:annotatedTarget` statement and why the graph must be refused.
///
/// A closure is a unit only when the node is an `owl:Axiom` and has no other
/// type, with exactly one `owl:annotatedProperty` that is a named IRI on
/// [`DROPPABLE_OBJECT_PREDICATES`], exactly one named `owl:annotatedSource` and
/// exactly one `owl:annotatedTarget`, nothing else refers to it, and every other statement of its own is citation
/// detail ([`CITATION_DETAIL_PREDICATES`]). The rest of the annotation (a
/// locator, a relation) goes with the target, so a part of an annotation is
/// never served alone.
///
/// A second type refuses the graph rather than going with the annotation: it
/// says the node is something else as well, and dropping it would drop a
/// statement about that. So does a second target: a good value beside the bad one
/// would go with it.
fn axiom_closure(
    quads: &[Quad],
    heads: &HashMap<BlankNode, String>,
) -> Result<HashMap<BlankNode, Vec<usize>>, (usize, String)> {
    let mut nodes: HashMap<BlankNode, AxiomNode> = heads
        .keys()
        .map(|b| (b.clone(), AxiomNode::default()))
        .collect();
    for (index, quad) in quads.iter().enumerate() {
        if let Term::BlankNode(b) = &quad.object {
            if let Some(node) = nodes.get_mut(b) {
                node.referred_to = true;
            }
        }
        let NamedOrBlankNode::BlankNode(subject) = &quad.subject else {
            continue;
        };
        let Some(node) = nodes.get_mut(subject) else {
            continue;
        };
        node.statements.push(index);
        let predicate = quad.predicate.as_str();
        if predicate == rdf::TYPE.as_str() {
            match &quad.object {
                Term::NamedNode(n) if n.as_str() == OWL_AXIOM => node.is_axiom = true,
                other => node.other_type = Some(other.to_string()),
            }
        } else if predicate == OWL_ANNOTATED_PROPERTY {
            node.properties.push(match &quad.object {
                Term::NamedNode(n) => Some(n.as_str().to_owned()),
                _ => None,
            });
        } else if predicate == OWL_ANNOTATED_SOURCE {
            node.sources += 1;
            if matches!(quad.object, Term::NamedNode(_)) {
                node.named_sources += 1;
            }
        } else if predicate == OWL_ANNOTATED_TARGET {
            node.targets += 1;
        } else if !CITATION_DETAIL_PREDICATES.contains(&predicate) {
            node.foreign = Some(predicate.to_owned());
        }
    }
    let mut out = HashMap::new();
    for (blank, node) in nodes {
        let target = *node
            .statements
            .iter()
            .find(|i| quads[**i].predicate.as_str() == OWL_ANNOTATED_TARGET)
            .unwrap_or(&node.statements[0]);
        let refuse = |reason: &str| (target, reason.to_owned());
        if !node.is_axiom {
            return Err(refuse("its blank node is not typed owl:Axiom"));
        }
        if let Some(other) = node.other_type {
            return Err(refuse(&format!(
                "its blank node is also typed {other}, so it is more than an axiom annotation"
            )));
        }
        let [Some(property)] = node.properties.as_slice() else {
            return Err(refuse(
                "its axiom annotation does not have exactly one named owl:annotatedProperty",
            ));
        };
        if !DROPPABLE_OBJECT_PREDICATES.contains(&property.as_str()) {
            return Err(refuse(&format!(
                "the axiom annotation qualifies <{property}>, which is not one of the citation \
                 annotations whose bad values may be left out"
            )));
        }
        if node.sources != 1 || node.named_sources != 1 {
            return Err(refuse(
                "its axiom annotation does not have exactly one named owl:annotatedSource",
            ));
        }
        if node.targets != 1 {
            return Err(refuse(
                "its axiom annotation does not have exactly one owl:annotatedTarget",
            ));
        }
        if node.referred_to {
            return Err(refuse(
                "the axiom annotation node is referred to by another statement",
            ));
        }
        if let Some(foreign) = node.foreign {
            return Err(refuse(&format!(
                "the axiom annotation carries <{foreign}>, which is not citation detail"
            )));
        }
        out.insert(blank, node.statements);
    }
    Ok(out)
}

/// The first invalid term of a statement the lenient parser produced, and its
/// position: an IRI that does not parse as an absolute IRI, or a
/// language-tagged literal whose tag is not well formed. `None` when every
/// term is valid.
fn invalid_term(quad: &Quad) -> Option<(Position, String)> {
    let iri = |n: &NamedNode| {
        NamedNode::new(n.as_str())
            .err()
            .map(|e| format!("invalid IRI <{}>: {e}", n.as_str()))
    };
    if let NamedOrBlankNode::NamedNode(n) = &quad.subject {
        if let Some(why) = iri(n) {
            return Some((Position::Subject, why));
        }
    }
    if let Some(why) = iri(&quad.predicate) {
        return Some((Position::Predicate, why));
    }
    let why = match &quad.object {
        Term::NamedNode(n) => iri(n),
        Term::Literal(l) => match l.language() {
            Some(tag) => Literal::new_language_tagged_literal(l.value(), tag)
                .err()
                .map(|e| format!("invalid language tag @{tag}: {e}")),
            None if l.datatype() == rdf::LANG_STRING => {
                Some("an rdf:langString literal without a language tag".to_owned())
            }
            None => {
                return iri(&l.datatype().into_owned())
                    .map(|why| (Position::Datatype, format!("{why} (datatype)")));
            }
        },
        Term::BlankNode(_) => None,
    };
    why.map(|w| (Position::Object, w))
}

/// In-process read-truth store loaded from the mirrored generation.
pub struct OxigraphStore {
    store: Option<Store>,
    loaded_files: Vec<String>,
    triples: usize,
    /// The ontology header's `owl:versionIRI`, read once at load.
    version_iri: Option<String>,
    /// Statements left out for an invalid term, and the first few named.
    rejected: Rejections,
    /// `sha256:<hex>` over the statements loaded (see
    /// [`GraphStatus::served_graph_digest`]).
    served_graph_digest: Option<String>,
    error: Option<String>,
    limits: QueryLimits,
    /// Slots for caller-written SPARQL.
    slots: Arc<Semaphore>,
    /// Slots for label search, which caller-written SPARQL cannot occupy.
    search_slots: Arc<Semaphore>,
}

impl OxigraphStore {
    /// Load the published-ontology allowlist from `data_dir` into a fresh
    /// in-memory store. Never returns `Result`, never panics: an absent dir,
    /// absent files, or a parse failure all yield an unavailable-but-honest
    /// store (`status().available == false`, reason in `status().error`).
    ///
    /// A term a strict parser refuses (an IRI that is not absolute, a malformed
    /// language tag) does not by itself refuse the graph, but the rule for what
    /// may be left out is an ALLOWLIST: everything not named refuses it. Each
    /// statement with an invalid term is classified:
    ///
    /// - LEFT OUT, and counted: the invalid term is the OBJECT (an invalid IRI
    ///   such as an unencoded `[` in a `dc:source` URL, or an invalid language
    ///   tag on a literal), the subject is a named node, and the predicate is
    ///   one of [`DROPPABLE_OBJECT_PREDICATES`], the citation annotations whose
    ///   loss costs a citation and nothing else. Today that is `dcterms:source`
    ///   alone; the constant's documentation says why, from the real bundle.
    /// - AXIOM ANNOTATION CLOSURE, left out as a UNIT (every statement with that
    ///   node as subject, each counted), never in part: an `owl:Axiom` blank
    ///   node whose `owl:annotatedTarget` is the invalid IRI, only when its
    ///   `owl:annotatedProperty` is one of [`DROPPABLE_OBJECT_PREDICATES`], it
    ///   has exactly one named `owl:annotatedSource`, nothing refers to the
    ///   node, and every other statement of its own is citation detail
    ///   (`vc:sourceLocator`, `vc:sourceRel`, `vc:sourceAt`); otherwise the
    ///   graph is refused.
    /// - EVERYTHING ELSE REFUSES THE WHOLE GRAPH (`status().available` is false
    ///   and `status().error` names the statement and why), whatever
    ///   [`MAX_REJECTED_STATEMENTS`] allows: an invalid SUBJECT (leaving it out
    ///   removes a fact about that node, such as a class declaration), PREDICATE
    ///   or DATATYPE IRI (`"1"^^<urn:bad[1]>`, on any predicate); a blank-node
    ///   subject (a restriction filler, a list cell or an axiom part); and an
    ///   invalid object of any predicate not on the list, whatever its
    ///   namespace: `rdf:`, `rdfs:` and `owl:` terms, `skos:broader`,
    ///   `vc:isPartOf`, `vc:hasPart`, `prov:wasDerivedFrom`, the deprecation,
    ///   status, supersession and visibility predicates, and a predicate in a
    ///   namespace nobody has met. Leaving any of these out would serve a class
    ///   missing from SPARQL while other indexes list it, a hierarchy edge or a
    ///   restriction filler gone, or a deprecated class presented as live.
    ///
    /// Nothing is rewritten, so every served statement is byte for byte the
    /// producer's, but the graph is then a subset of the published bundle:
    /// see [`OxigraphStore::status`] for the count and the first samples. A
    /// Turtle syntax error still refuses the graph, as does losing more than
    /// [`MAX_REJECTED_STATEMENTS`] statements.
    ///
    /// Limits are read once from the environment ([`QueryLimits::from_env`]).
    pub fn load(data_dir: impl AsRef<Path>) -> Self {
        Self::load_with_limits(data_dir, QueryLimits::from_env())
    }

    /// [`OxigraphStore::load`] with the limits given by the caller. A
    /// `max_concurrent` of zero is raised to one.
    pub fn load_with_limits(data_dir: impl AsRef<Path>, limits: QueryLimits) -> Self {
        let dir = data_dir.as_ref();
        let store = match Store::new() {
            Ok(s) => s,
            Err(e) => return Self::failed(format!("store init failed: {e}"), limits),
        };
        let mut loaded = Vec::new();
        let mut rejected = Rejections::default();
        let mut digest = Sha256::new();
        for name in ALLOWLIST {
            let path = dir.join(name);
            if !path.exists() {
                continue;
            }
            let file = match File::open(&path) {
                Ok(f) => f,
                Err(e) => return Self::failed(format!("graph load failed: {e}"), limits),
            };
            if let Err(e) = load_turtle(
                &store,
                name,
                BufReader::new(file),
                &mut rejected,
                &mut digest,
            ) {
                return Self::failed(format!("graph load failed: {e}"), limits);
            }
            loaded.push((*name).to_owned());
        }
        if rejected.count > MAX_REJECTED_STATEMENTS {
            return Self::failed(
                format!(
                    "graph load failed: {} invalid statements, more than the {MAX_REJECTED_STATEMENTS} \
                     a bundle may lose; the first: {}",
                    rejected.count,
                    rejected.samples.first().map_or("", String::as_str)
                ),
                limits,
            );
        }
        if loaded.is_empty() {
            // Divergence from Python (which reports available=true for an empty
            // store): with no allowlisted artifact present we report
            // available=false, which is the honest /health signal for fail-open.
            return Self::failed(
                format!(
                    "no published-ontology artifacts (ontology.ttl / ontology-inferred.ttl) in {}",
                    dir.display()
                ),
                limits,
            );
        }
        let triples = store.len().unwrap_or(0);
        let version_iri = ontology_version_iri(&store);
        Self {
            store: Some(store),
            loaded_files: loaded,
            triples,
            version_iri,
            rejected,
            served_graph_digest: Some(format!("sha256:{:x}", digest.finalize())),
            error: None,
            limits,
            slots: Arc::new(Semaphore::new(limits.max_concurrent.max(1))),
            search_slots: Arc::new(Semaphore::new(limits.max_concurrent.max(1))),
        }
    }

    /// Every statement left out for an invalid term, in file order.
    pub fn rejected_statements(&self) -> &[RejectedStatement] {
        &self.rejected.all
    }

    fn failed(error: String, limits: QueryLimits) -> Self {
        Self {
            store: None,
            loaded_files: Vec::new(),
            triples: 0,
            version_iri: None,
            rejected: Rejections::default(),
            served_graph_digest: None,
            error: Some(error),
            limits,
            slots: Arc::new(Semaphore::new(limits.max_concurrent.max(1))),
            search_slots: Arc::new(Semaphore::new(limits.max_concurrent.max(1))),
        }
    }

    /// Validate, clamp and evaluate one query under the store's bounds (see
    /// the crate docs). Needs a Tokio runtime.
    async fn run(&self, query: &str, slots: &Arc<Semaphore>) -> Result<SparqlResult, LoomError> {
        let store = self.store.clone().ok_or_else(|| {
            LoomError::GraphUnavailable(
                self.error
                    .clone()
                    .unwrap_or_else(|| "store not loaded".to_owned()),
            )
        })?;
        validate(query)?;
        let clamped = clamp(query, self.limits.default_limit);
        let max_rows = self.limits.max_rows;
        let timeout = self.limits.timeout;
        let deadline = Instant::now() + timeout;

        // The slot travels into the query thread, so it is released when the
        // evaluation has actually stopped, not when the caller stops waiting.
        let Ok(slot) = tokio::time::timeout_at(deadline, Arc::clone(slots).acquire_owned()).await
        else {
            return Err(LoomError::QueryBusy(format!(
                "no query slot came free within {} ms ({} run at once)",
                timeout.as_millis(),
                self.limits.max_concurrent.max(1)
            )));
        };
        let slot =
            slot.map_err(|_| LoomError::GraphUnavailable("query slots closed".to_owned()))?;

        let token = CancellationToken::new();
        // Dropped on every way out of this function, including the caller
        // dropping the future: the evaluation is told to stop.
        let _stop = CancelOnDrop(token.clone());
        let (answer, answered) = oneshot::channel();
        // A thread per query, not the blocking pool: the pool's stacks are
        // small enough for a nested query to overflow. The slot cap is what
        // bounds how many of these exist.
        std::thread::Builder::new()
            .name("loom-sparql".to_owned())
            .stack_size(QUERY_STACK_BYTES)
            .spawn(move || {
                let result = guarded(&store, &clamped, token, max_rows);
                // Freed before the answer goes out, so a caller that has its
                // answer can count on the slot. The caller may also have
                // gone, in which case nobody is left to tell.
                drop(slot);
                let _ = answer.send(result);
            })
            .map_err(|e| LoomError::GraphUnavailable(format!("query thread not started: {e}")))?;
        match tokio::time::timeout_at(deadline, answered).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(LoomError::GraphUnavailable(
                "query thread ended without an answer".to_owned(),
            )),
            Err(_) => Err(timed_out(timeout)),
        }
    }
}

fn timed_out(timeout: Duration) -> LoomError {
    LoomError::QueryTimeout(format!(
        "no answer within {} ms (the wait for a slot included)",
        timeout.as_millis()
    ))
}

/// A cancelled evaluation is the deadline (or the caller leaving); anything
/// else the evaluator rejects is the query's fault.
fn eval_error(e: &QueryEvaluationError) -> LoomError {
    if matches!(e, QueryEvaluationError::Cancelled) {
        LoomError::QueryTimeout("stopped at its deadline".to_owned())
    } else {
        LoomError::BadQuery(e.to_string())
    }
}

/// Everything that parses the query: the shape guard, then the evaluation.
/// Runs on the query thread, whose stack is sized for it.
fn guarded(
    store: &Store,
    query: &str,
    token: CancellationToken,
    max_rows: usize,
) -> Result<SparqlResult, LoomError> {
    shape::check(query)?;
    evaluate(store, query, token, max_rows)
}

/// Parse and evaluate on the calling (query) thread. Results are lazy, so
/// collecting the rows is where the work happens and must stay in here.
fn evaluate(
    store: &Store,
    query: &str,
    token: CancellationToken,
    max_rows: usize,
) -> Result<SparqlResult, LoomError> {
    let results = SparqlEvaluator::new()
        .with_cancellation_token(token)
        .parse_query(query)
        .map_err(|e| LoomError::BadQuery(e.to_string()))?
        .on_store(store)
        .execute()
        .map_err(|e| eval_error(&e))?;
    to_sparql_result(results, max_rows)
}

fn to_sparql_result(results: QueryResults<'_>, max_rows: usize) -> Result<SparqlResult, LoomError> {
    match results {
        QueryResults::Boolean(b) => Ok(SparqlResult {
            columns: Vec::new(),
            rows: Vec::new(),
            boolean: Some(b),
            truncated: false,
        }),
        QueryResults::Solutions(solutions) => {
            let columns: Vec<String> = solutions
                .variables()
                .iter()
                .map(|v| v.as_str().to_owned())
                .collect();
            let mut rows = Vec::new();
            let mut truncated = false;
            for (i, sol) in solutions.enumerate() {
                if i >= max_rows {
                    truncated = true;
                    break;
                }
                let sol = sol.map_err(|e| eval_error(&e))?;
                let row = columns
                    .iter()
                    .map(|c| sol.get(c.as_str()).map_or_else(String::new, term_str))
                    .collect();
                rows.push(row);
            }
            Ok(SparqlResult {
                columns,
                rows,
                boolean: None,
                truncated,
            })
        }
        QueryResults::Graph(triples) => {
            // CONSTRUCT/DESCRIBE yield triples, not bindings — Python emitted a
            // single "triple" column of `str(triple)`; we keep that shape.
            let mut rows = Vec::new();
            let mut truncated = false;
            for (i, tr) in triples.enumerate() {
                if i >= max_rows {
                    truncated = true;
                    break;
                }
                let tr = tr.map_err(|e| eval_error(&e))?;
                rows.push(vec![tr.to_string()]);
            }
            Ok(SparqlResult {
                columns: vec!["triple".to_owned()],
                rows,
                boolean: None,
                truncated,
            })
        }
    }
}

#[async_trait]
impl GraphStore for OxigraphStore {
    async fn query(&self, sparql: &str) -> Result<SparqlResult, LoomError> {
        self.run(sparql, &self.slots).await
    }

    async fn search_labels(&self, needle: &str, limit: usize) -> Result<Vec<LabelHit>, LoomError> {
        // Python trims + lowercases the needle; empty → error.
        let needle_lower = needle.trim().to_lowercase();
        if needle_lower.is_empty() {
            return Err(LoomError::BadQuery("empty query".to_owned()));
        }
        let result = self
            .run(&label_query(&needle_lower, limit), &self.search_slots)
            .await?;
        // columns are [s, p, label] by construction.
        let hits = result
            .rows
            .into_iter()
            .filter_map(|mut row| {
                if row.len() < 3 {
                    return None;
                }
                let label = row.pop().unwrap();
                let predicate = row.pop().unwrap();
                let iri = row.pop().unwrap();
                Some(LabelHit {
                    iri: Iri::new(iri),
                    label,
                    predicate,
                })
            })
            .collect();
        Ok(hits)
    }

    fn status(&self) -> GraphStatus {
        GraphStatus {
            available: self.store.is_some(),
            triples: self.triples,
            loaded_files: self.loaded_files.clone(),
            error: self.error.clone(),
            version_iri: self.version_iri.clone(),
            rejected_statements: self.rejected.count,
            rejected: self.rejected.samples.clone(),
            partial: self.rejected.count > 0,
            served_graph_digest: self.served_graph_digest.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a store directly from a Turtle string (bypassing the file
    /// allowlist) so the clamp/row-cap behaviour can be exercised without a
    /// tempdir. Test-only.
    fn store_from_turtle(ttl: &str, default_limit: usize, max_rows: usize) -> OxigraphStore {
        store_with_limits(
            ttl,
            QueryLimits {
                default_limit,
                max_rows,
                ..QueryLimits::default()
            },
        )
    }

    fn store_with_limits(ttl: &str, limits: QueryLimits) -> OxigraphStore {
        let store = Store::new().unwrap();
        store
            .load_from_reader(RdfFormat::Turtle, ttl.as_bytes())
            .unwrap();
        let triples = store.len().unwrap();
        let version_iri = ontology_version_iri(&store);
        OxigraphStore {
            store: Some(store),
            loaded_files: vec!["inline.ttl".to_owned()],
            triples,
            version_iri,
            rejected: Rejections::default(),
            served_graph_digest: None,
            error: None,
            limits,
            slots: Arc::new(Semaphore::new(limits.max_concurrent.max(1))),
            search_slots: Arc::new(Semaphore::new(limits.max_concurrent.max(1))),
        }
    }

    #[test]
    fn status_reports_the_ontology_headers_version_iri() {
        let ttl = "@prefix owl: <http://www.w3.org/2002/07/owl#> .\n\
                   <https://example.org/ontology> a owl:Ontology ;\n\
                   owl:versionIRI <https://example.org/ontology/sha256-12-abc> .\n\
                   <https://example.org/ontology/inferred> a owl:Ontology .\n\
                   <urn:ex:not-a-header> owl:versionIRI <urn:ex:ignored> .\n";
        let store = store_from_turtle(ttl, 10, 10);
        assert_eq!(
            store.status().version_iri.as_deref(),
            Some("https://example.org/ontology/sha256-12-abc")
        );
    }

    #[test]
    fn two_headers_with_different_version_iris_name_no_single_identity() {
        let ttl = "@prefix owl: <http://www.w3.org/2002/07/owl#> .\n\
                   <urn:ex:a> a owl:Ontology ; owl:versionIRI <urn:ex:a1> .\n\
                   <urn:ex:b> a owl:Ontology ; owl:versionIRI <urn:ex:b1> .\n";
        assert_eq!(store_from_turtle(ttl, 10, 10).status().version_iri, None);
        assert_eq!(
            store_from_turtle("<urn:ex:s> <urn:ex:p> <urn:ex:o> .", 10, 10)
                .status()
                .version_iri,
            None
        );
    }

    const FORBIDDEN_VERBS: [&str; 10] = [
        "INSERT", "DELETE", "LOAD", "CLEAR", "DROP", "CREATE", "COPY", "MOVE", "ADD", "SERVICE",
    ];

    #[test]
    fn each_forbidden_verb_is_rejected() {
        for verb in FORBIDDEN_VERBS {
            // Even wrapped in an otherwise-valid SELECT, the write/SERVICE verb
            // wins (forbidden is checked first).
            let q = format!("SELECT * WHERE {{ ?s ?p ?o }} ; {verb} something");
            let err = validate(&q).unwrap_err();
            assert!(
                matches!(err, LoomError::BadQuery(_)),
                "verb {verb} should be BadQuery, got {err:?}"
            );
            // And lowercase — the clamp is case-insensitive.
            assert!(validate(&verb.to_lowercase()).is_err(), "lowercase {verb}");
        }
    }

    #[test]
    fn update_keywords_inside_literals_iris_and_comments_pass() {
        let ok = [
            r#"SELECT ?s WHERE { ?s ?p ?l FILTER(CONTAINS(LCASE(STR(?l)), "add")) }"#,
            r#"SELECT ?s WHERE { ?s ?p ?l FILTER(CONTAINS(?l, "move")) }"#,
            "SELECT ?s WHERE { ?s ?p 'insert delete drop' }",
            "SELECT ?s WHERE { ?s ?p \"\"\"line one\nclear copy\"\"\" }",
            r#"SELECT ?s WHERE { ?s ?p "say \"load\" now" }"#,
            "SELECT ?s WHERE { ?s <urn:x:create> ?o }",
            "SELECT ?s WHERE { ?s ?p ?o } # drop everything\n",
            "# INSERT in a leading comment\nSELECT * WHERE { ?s ?p ?o }",
            "SELECT * WHERE { ?s ?p ?o FILTER(?o < 5 && ?o > 1) }",
        ];
        for q in ok {
            assert!(validate(q).is_ok(), "should pass: {q}");
        }
    }

    #[test]
    fn variables_and_prefixed_names_spelt_like_update_keywords_pass() {
        // LOOM-SPARQL-DENYLIST-OVERREFUSES: a variable, a prefix label or a
        // prefixed name's local part is a name, not an operation.
        let ok = [
            "SELECT ?add WHERE { ?add ?p ?o }",
            "SELECT $drop WHERE { $drop ?p ?o }",
            "PREFIX c: <urn:c#> SELECT ?s WHERE { ?s a c:Service }",
            "PREFIX add: <urn:a#> SELECT ?s WHERE { ?s add:p ?o }",
            "PREFIX ex: <urn:e#> SELECT ?s WHERE { ?s ex:load ?o ; ex:Copy ?c }",
            "SELECT (COUNT(?move) AS ?create) WHERE { ?s ?p ?move }",
        ];
        for q in ok {
            assert!(validate(q).is_ok(), "should pass: {q}");
        }
    }

    #[test]
    fn keywords_beside_names_are_still_refused() {
        let refused = [
            "SELECT * WHERE { SERVICE <http://x/sparql> { ?s ?p ?o } }",
            "SELECT * WHERE { ?s ?p ?o . SERVICE ?x { ?a ?b ?c } }",
            "PREFIX ex: <urn:e#> INSERT DATA { ex:a ex:b ex:c }",
            "DROP GRAPH <urn:g>",
            "SELECT ?s WHERE { ?s ?p ?o } ;CLEAR ALL",
        ];
        for q in refused {
            assert!(validate(q).is_err(), "should be refused: {q}");
        }
    }

    #[test]
    fn real_update_operations_stay_refused() {
        let bad = [
            "INSERT DATA { <urn:a> <urn:b> <urn:c> }",
            "insert data { <urn:a> <urn:b> \"x\" }",
            "DELETE WHERE { ?s ?p ?o }",
            "LOAD <http://example.org/data>",
            "CLEAR ALL",
            "DROP GRAPH <urn:g>",
            "CREATE GRAPH <urn:g>",
            "ADD <urn:a> TO <urn:b>",
            "MOVE <urn:a> TO <urn:b>",
            "COPY <urn:a> TO <urn:b>",
            "PrEfIx ex: <urn:x#> InSeRt DaTa { ex:a ex:b ex:c }",
            "PREFIX ex: <urn:x#>\nPREFIX y: <urn:y#>\nDELETE { ?s ?p ?o } WHERE { ?s ?p ?o }",
            "PREFIX ex: <urn:x#> MOVE ex:a TO ex:b",
            "SELECT * WHERE { ?s ?p \"x\" } ; DROP ALL",
            "SELECT * WHERE { SERVICE <http://example.org/sparql> { ?s ?p ?o } }",
            // A literal closing must not swallow a following real keyword.
            "SELECT * WHERE { ?s ?p \"a\" } ; ADD <urn:a> TO <urn:b>",
            // Unterminated literal fails closed.
            "SELECT * WHERE { ?s ?p \"oops } ; DROP ALL",
        ];
        for q in bad {
            assert!(validate(q).is_err(), "should be refused: {q}");
        }
    }

    #[test]
    fn limit_ignores_literal_and_comment_text() {
        let q = "SELECT ?s WHERE { ?s ?p \"LIMIT 5\" }";
        assert!(clamp(q, 7).ends_with("LIMIT 7"));
    }

    #[test]
    fn each_read_form_is_accepted() {
        let reads = [
            "SELECT * WHERE { ?s ?p ?o }",
            "ASK { ?s ?p ?o }",
            "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }",
            "DESCRIBE <urn:ngm:class:knowledge-graph>",
        ];
        for q in reads {
            assert!(validate(q).is_ok(), "read form should pass: {q}");
        }
    }

    #[test]
    fn non_read_form_is_rejected() {
        // No write verb, but no read form either.
        let err = validate("PREFIX ex: <urn:x#> WHERE { ?s ?p ?o }").unwrap_err();
        assert!(matches!(err, LoomError::BadQuery(_)));
    }

    #[test]
    fn limit_injected_exactly_once_when_absent() {
        let out = clamp("SELECT ?s WHERE { ?s ?p ?o }", 10_000);
        assert!(
            out.contains("LIMIT 10000"),
            "expected injected LIMIT: {out}"
        );
        assert_eq!(
            out.matches("LIMIT").count(),
            1,
            "LIMIT must appear exactly once: {out}"
        );
    }

    #[test]
    fn limit_not_injected_when_present() {
        let q = "SELECT ?s WHERE { ?s ?p ?o } LIMIT 5";
        assert_eq!(clamp(q, 10_000), q, "explicit LIMIT must be left untouched");
    }

    #[test]
    fn limit_not_injected_for_non_select_read_forms() {
        for q in [
            "ASK { ?s ?p ?o }",
            "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }",
            "DESCRIBE <urn:x>",
        ] {
            assert_eq!(clamp(q, 10_000), q, "non-SELECT must not get LIMIT: {q}");
        }
    }

    #[test]
    fn limit_injected_for_prefix_led_select() {
        // Better-than-Python (audit finding 3): a leading PREFIX no longer lets a
        // SELECT bypass the clamp — LIMIT is injected exactly once.
        let q = "PREFIX ex: <urn:x#>\nSELECT ?s WHERE { ?s ?p ?o }";
        let out = clamp(q, 10_000);
        assert!(
            out.contains("LIMIT 10000"),
            "expected injected LIMIT: {out}"
        );
        assert_eq!(out.matches("LIMIT").count(), 1, "exactly once: {out}");
    }

    #[test]
    fn limit_not_injected_for_prefix_led_select_with_existing_limit() {
        let q = "PREFIX ex: <urn:x#>\nSELECT ?s WHERE { ?s ?p ?o } LIMIT 5";
        assert_eq!(clamp(q, 10_000), q, "explicit LIMIT must be left untouched");
    }

    #[test]
    fn limit_injected_for_base_and_prefix_chain() {
        // A BASE + multiple PREFIX + comment prologue is consumed; the effective
        // leading keyword is SELECT, so the clamp fires.
        let q = "BASE <urn:base#>\n# a comment\nPREFIX ex: <urn:x#>\nPREFIX : <urn:y#>\nSELECT ?s WHERE { ?s ?p ?o }";
        let out = clamp(q, 10_000);
        assert!(
            out.contains("LIMIT 10000"),
            "expected injected LIMIT: {out}"
        );
        assert_eq!(out.matches("LIMIT").count(), 1, "exactly once: {out}");
    }

    #[test]
    fn limit_not_injected_for_prefix_led_non_select() {
        // ASK/CONSTRUCT/DESCRIBE keep their no-LIMIT behaviour even behind a
        // PREFIX prologue (their first effective keyword is not SELECT).
        for q in [
            "PREFIX ex: <urn:x#>\nASK { ?s ?p ?o }",
            "PREFIX ex: <urn:x#>\nCONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }",
            "PREFIX ex: <urn:x#>\nDESCRIBE <urn:x>",
        ] {
            assert_eq!(clamp(q, 10_000), q, "non-SELECT must not get LIMIT: {q}");
        }
    }

    #[test]
    fn limit_injection_strips_trailing_semicolon() {
        let out = clamp("SELECT ?s WHERE { ?s ?p ?o } ;", 10_000);
        assert!(out.trim_end().ends_with("LIMIT 10000"), "{out}");
        assert!(
            !out.contains(';'),
            "trailing semicolon must be stripped: {out}"
        );
    }

    #[tokio::test]
    async fn row_cap_sets_truncated() {
        let ttl = "@prefix ex: <urn:ex:> .\n\
                   ex:a ex:p ex:1 .\nex:a ex:p ex:2 .\nex:a ex:p ex:3 .\n\
                   ex:a ex:p ex:4 .\nex:a ex:p ex:5 .\n";
        let store = store_from_turtle(ttl, 10_000, 2);
        let res = store.query("SELECT ?o WHERE { ?s ?p ?o }").await.unwrap();
        assert_eq!(res.rows.len(), 2, "row cap keeps exactly max_rows");
        assert!(res.truncated, "over-cap result must set truncated");
    }

    #[tokio::test]
    async fn injected_limit_actually_caps_results() {
        let ttl = "@prefix ex: <urn:ex:> .\n\
                   ex:a ex:p ex:1 .\nex:a ex:p ex:2 .\nex:a ex:p ex:3 .\n\
                   ex:a ex:p ex:4 .\nex:a ex:p ex:5 .\n";
        // default_limit=3, high max_rows: the injected LIMIT (not the row cap)
        // bounds the result and truncated stays false.
        let store = store_from_turtle(ttl, 3, 10_000);
        let res = store.query("SELECT ?o WHERE { ?s ?p ?o }").await.unwrap();
        assert_eq!(res.rows.len(), 3, "injected LIMIT caps the result");
        assert!(!res.truncated, "a LIMIT-bounded result is not truncated");
    }

    #[tokio::test]
    async fn ask_returns_boolean() {
        let ttl = "@prefix ex: <urn:ex:> .\nex:a ex:p ex:b .\n";
        let store = store_from_turtle(ttl, 10_000, 10_000);
        let yes = store.query("ASK { ?s ?p ?o }").await.unwrap();
        assert_eq!(yes.boolean, Some(true));
        let no = store.query("ASK { <urn:ex:absent> ?p ?o }").await.unwrap();
        assert_eq!(no.boolean, Some(false));
    }

    #[tokio::test]
    async fn write_query_is_bad_query_not_executed() {
        let store = store_from_turtle(
            "@prefix ex: <urn:ex:> .\nex:a ex:p ex:b .\n",
            10_000,
            10_000,
        );
        let err = store
            .query("INSERT DATA { <urn:ex:x> <urn:ex:p> <urn:ex:y> }")
            .await
            .unwrap_err();
        assert!(matches!(err, LoomError::BadQuery(_)));
    }

    #[tokio::test]
    async fn unavailable_store_fails_open() {
        let store = OxigraphStore::load("/nonexistent-loom-data-dir");
        assert!(!store.status().available);
        let err = store
            .query("SELECT * WHERE { ?s ?p ?o }")
            .await
            .unwrap_err();
        assert!(matches!(err, LoomError::GraphUnavailable(_)));
    }

    #[test]
    fn term_str_strips_decoration() {
        use oxigraph::model::{Literal, NamedNode};
        let iri: Term = NamedNode::new("urn:ngm:class:kg").unwrap().into();
        assert_eq!(term_str(&iri), "urn:ngm:class:kg");
        let plain: Term = Literal::new_simple_literal("Knowledge Graph").into();
        assert_eq!(term_str(&plain), "Knowledge Graph");
        let typed: Term = Literal::new_typed_literal(
            "42",
            NamedNode::new("http://www.w3.org/2001/XMLSchema#integer").unwrap(),
        )
        .into();
        assert_eq!(term_str(&typed), "42");
        let lang: Term = Literal::new_language_tagged_literal("Graphe", "fr")
            .unwrap()
            .into();
        assert_eq!(term_str(&lang), "Graphe");
    }
    // -- bounded work -------------------------------------------------------

    /// 30,000 triples. A two-way cross product over them is 9e8 rows: far
    /// beyond any test's patience, and the widest shape the guard serves.
    fn wide_turtle() -> String {
        let rows: Vec<String> = (0..30_000)
            .map(|i| format!("ex:s{i} ex:p ex:o{i} ."))
            .collect();
        format!("@prefix ex: <http://example.org/> .\n{}\n", rows.join("\n"))
    }

    /// Returns one row, so the LIMIT clamp and the row cap never bite: only a
    /// deadline can stop it.
    const EXPENSIVE: &str = "SELECT (COUNT(*) AS ?n) WHERE \
        { ?a ?b ?c . ?d ?e ?f }";
    const CHEAP: &str = "ASK { ?s ?p ?o }";

    fn bounded(timeout_ms: u64, max_concurrent: usize) -> OxigraphStore {
        store_with_limits(
            &wide_turtle(),
            QueryLimits {
                timeout: Duration::from_millis(timeout_ms),
                max_concurrent,
                ..QueryLimits::default()
            },
        )
    }

    /// Wait until every slot is free again, or fail after five seconds.
    async fn slots_return(store: &OxigraphStore) {
        let want = store.limits.max_concurrent;
        for _ in 0..500 {
            if store.slots.available_permits() == want {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!(
            "a stopped query still holds a slot: {} of {want} free",
            store.slots.available_permits()
        );
    }

    #[tokio::test]
    async fn an_expensive_query_is_stopped_at_its_deadline() {
        let store = bounded(200, 1);
        let started = std::time::Instant::now();
        let err = store.query(EXPENSIVE).await.unwrap_err();
        assert!(matches!(err, LoomError::QueryTimeout(_)), "got {err:?}");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "the caller waited {:?} on a 200 ms deadline",
            started.elapsed()
        );
        // The evaluation itself stopped: the only slot comes back, and the
        // next query runs. Without cancellation it would be held for minutes.
        slots_return(&store).await;
        assert_eq!(store.query(CHEAP).await.unwrap().boolean, Some(true));
    }

    #[tokio::test]
    async fn a_full_house_reports_busy_without_starting_the_query() {
        let store = bounded(100, 1);
        // The test holds the only slot itself, so nothing can free it early.
        let held = Arc::clone(&store.slots).try_acquire_owned().unwrap();
        let err = store.query(CHEAP).await.unwrap_err();
        assert!(matches!(err, LoomError::QueryBusy(_)), "got {err:?}");
        drop(held);
        assert_eq!(store.query(CHEAP).await.unwrap().boolean, Some(true));
    }

    /// One runtime thread. If the query ran on it, the ticker below could not
    /// advance until the query returned.
    #[tokio::test(flavor = "current_thread")]
    async fn a_slow_query_does_not_block_the_async_thread() {
        let store = bounded(400, 1);
        let ticks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ticker = {
            let ticks = std::sync::Arc::clone(&ticks);
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    ticks.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            })
        };
        let err = store.query(EXPENSIVE).await.unwrap_err();
        ticker.abort();
        assert!(matches!(err, LoomError::QueryTimeout(_)), "got {err:?}");
        let seen = ticks.load(std::sync::atomic::Ordering::Relaxed);
        assert!(
            seen >= 10,
            "only {seen} ticks in 400 ms: the query held the thread"
        );
        slots_return(&store).await;
    }

    #[tokio::test]
    async fn a_caller_that_goes_away_stops_its_query() {
        // A deadline far past the test: only the dropped future can stop it.
        let store = std::sync::Arc::new(bounded(600_000, 1));
        let call = {
            let store = std::sync::Arc::clone(&store);
            tokio::spawn(async move { store.query(EXPENSIVE).await })
        };
        while store.slots.available_permits() != 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        call.abort();
        slots_return(&store).await;
    }

    #[tokio::test]
    async fn label_search_runs_under_the_same_bounds() {
        let store = bounded(100, 1);
        let held = Arc::clone(&store.search_slots).try_acquire_owned().unwrap();
        let err = store.search_labels("anything", 5).await.unwrap_err();
        assert!(matches!(err, LoomError::QueryBusy(_)), "got {err:?}");
        drop(held);
    }

    #[tokio::test]
    async fn sparql_cannot_occupy_the_label_search_slots() {
        let store = bounded(2_000, 1);
        // Every SPARQL slot is taken, as by a query that is slow to stop.
        let _held = Arc::clone(&store.slots).try_acquire_owned().unwrap();
        assert!(store.search_labels("anything", 5).await.unwrap().is_empty());
    }

    // -- queries that used to kill the process ---------------------------------

    #[test]
    fn an_oversized_or_deeply_nested_query_is_refused_unparsed() {
        // About 1,000 nested groups overflowed the parser on a 2 MiB stack.
        // This runs on the test thread, whose stack is that size: the query
        // must be turned away before anything parses it.
        let nested = format!("ASK {}?s ?p ?o{}", "{".repeat(1_000), "}".repeat(1_000));
        let err = validate(&nested).unwrap_err();
        assert!(
            matches!(&err, LoomError::BadQuery(m) if m.contains("nests")),
            "got {err:?}"
        );
        let parens = format!(
            "ASK {{ ?s ?p ?o FILTER({}1{}) }}",
            "(".repeat(1_000),
            ")".repeat(1_000)
        );
        assert!(matches!(validate(&parens), Err(LoomError::BadQuery(_))));
        let brackets = format!(
            "ASK {{ ?s ?p {}{} }}",
            "[ ?p ".repeat(1_000),
            "]".repeat(1_000)
        );
        assert!(matches!(validate(&brackets), Err(LoomError::BadQuery(_))));

        let long = format!("ASK {{ {} }}", "?s ?p ?o . ".repeat(MAX_QUERY_BYTES / 10));
        let err = validate(&long).unwrap_err();
        assert!(
            matches!(&err, LoomError::BadQuery(m) if m.contains("bytes")),
            "got {err:?}"
        );
        // Brackets inside a literal or a comment are not nesting.
        let quoted = format!("ASK {{ ?s ?p \"{}\" }}", "(".repeat(500));
        assert!(validate(&quoted).is_ok());
        let commented = format!("ASK {{ ?s ?p ?o }} # {}", "(".repeat(500));
        assert!(validate(&commented).is_ok());
    }

    #[test]
    fn brackets_after_a_comparison_are_still_counted() {
        // `<((((1))))&&?y>` has no whitespace, so it reads as an IRI to a scan
        // that cannot parse; the brackets in it are real.
        let hidden = format!(
            "ASK {{ ?s ?p ?y FILTER(?y<{}1{}&&?y>0) }}",
            "(".repeat(1_000),
            ")".repeat(1_000)
        );
        let err = validate(&hidden).unwrap_err();
        assert!(
            matches!(&err, LoomError::BadQuery(m) if m.contains("nests")),
            "got {err:?}"
        );
        // An ordinary comparison and an ordinary IRI are untouched.
        assert!(validate("ASK { ?s <http://e/p(1)> ?y FILTER(?y < (1 + 2)) }").is_ok());
    }

    #[test]
    fn quotes_that_never_close_are_scanned_once() {
        // Each `"` here opens a literal that does not close before the line
        // ends. Scanning every one of them to the end of the line took 58 ms
        // on an async worker at the length cap; they are left as written.
        let open = "\"\\".repeat(2_000);
        assert_eq!(mask_non_code(&open), open);
        let long = "\\'''".repeat(2_000);
        assert_eq!(mask_non_code(&long), long);
        // A literal that does close, later on, is still masked.
        assert_eq!(
            mask_non_code("\"\\\"never\n \"DROP\" 'x"),
            "\"\\\"never\n \"    \" 'x"
        );
        assert_eq!(mask_non_code("'a\n'b' \"c\" 'd'"), "'a\n' ' \" \" ' '");
    }

    #[tokio::test]
    async fn nesting_within_the_cap_is_parsed_and_answered() {
        let store = bounded(5_000, 1);
        let depth = MAX_NESTING - 4;
        let nested = format!("ASK {}?s ?p ?o{}", "{".repeat(depth), "}".repeat(depth));
        assert_eq!(store.query(&nested).await.unwrap().boolean, Some(true));
        // Refused queries give their slot straight back.
        let deep = format!("ASK {}?s ?p ?o{}", "{".repeat(1_000), "}".repeat(1_000));
        assert!(matches!(
            store.query(&deep).await,
            Err(LoomError::BadQuery(_))
        ));
        slots_return(&store).await;
    }

    /// Each of these did unbounded work that no deadline could stop: no store
    /// read happens inside it. All are refused before they start, and the
    /// refusal leaves the slot free.
    #[tokio::test]
    async fn shapes_that_outrun_cancellation_are_refused() {
        let store = bounded(5_000, 1);
        let binds: Vec<String> = (1..=31)
            .map(|i| format!("BIND(CONCAT(?v{p}, ?v{p}) AS ?v{i})", p = i - 1))
            .collect();
        let doubling = format!("BIND(\"x\" AS ?v0) {}", binds.join(" "));
        let values: Vec<String> = (0..200).map(|i| i.to_string()).collect();
        let values = values.join(" ");
        for q in [
            "SELECT (COUNT(*) AS ?n) { ?a ?b ?c . ?d ?e ?f . ?g ?h ?i }".to_owned(),
            format!("SELECT ?v31 {{ {doubling} }}"),
            format!("SELECT (COUNT(*) AS ?n) {{ VALUES ?x {{ {values} }} VALUES ?y {{ {values} }} }}"),
            "SELECT (COUNT(*) AS ?n) { VALUES (?a ?c ?e) { (UNDEF UNDEF UNDEF) } \
             ?a ?p ?x . ?c ?q ?y . ?e ?r ?z }"
                .to_owned(),
            "ASK { FILTER EXISTS { ?a ?b ?c . ?d ?e ?f . ?g ?h ?i } }".to_owned(),
            "SELECT (COUNT(*) AS ?n) { ?a <http://example.org/p>+ ?b . ?c <http://example.org/p>+ ?d }"
                .to_owned(),
            format!("ASK {{ {} }}", "?s <http://example.org/p> ?o . ".repeat(200)),
        ] {
            let err = store.query(&q).await.unwrap_err();
            assert!(matches!(err, LoomError::BadQuery(_)), "got {err:?} for {q}");
            assert_eq!(store.slots.available_permits(), 1, "slot held after {q}");
        }
    }

    #[test]
    fn zero_slots_are_raised_to_one() {
        let store = store_with_limits(
            "",
            QueryLimits {
                max_concurrent: 0,
                ..QueryLimits::default()
            },
        );
        assert_eq!(store.slots.available_permits(), 1);
    }

    // --- one bad statement is rejected, not the whole graph -----------------

    /// The shape ontomark 0.16.0 writes for such a page: a class
    /// whose `dc:source` URL carries an unencoded `[`, which no strict parser
    /// accepts as an IRI.
    const BAD_SOURCE: &str = "https://papers.example.org/list?author[0]=17";

    fn bundle_dir(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, body) in files {
            std::fs::write(dir.path().join(name), body).unwrap();
        }
        dir
    }

    fn class_with_source(n: usize, source: &str) -> String {
        format!(
            "<https://example.org/c{n}> a <http://www.w3.org/2002/07/owl#Class> ;\n\
             <http://www.w3.org/2000/01/rdf-schema#label> \"Class {n}\"@en ;\n\
             <http://purl.org/dc/terms/source> <{source}> .\n"
        )
    }

    #[tokio::test]
    async fn one_invalid_iri_rejects_its_statement_and_keeps_the_graph() {
        let ttl = format!(
            "{}{}",
            class_with_source(1, BAD_SOURCE),
            class_with_source(2, "https://example.org/fine")
        );
        let dir = bundle_dir(&[("ontology.ttl", &ttl), ("ontology-inferred.ttl", "")]);
        let store = OxigraphStore::load_with_limits(dir.path(), QueryLimits::default());
        let status = store.status();
        assert!(
            status.available,
            "the graph was refused: {:?}",
            status.error
        );
        // Six statements written, the one carrying the bad IRI left out: the
        // rest of its subject's statements (type, label) are kept.
        assert_eq!(status.triples, 5);
        assert_eq!(status.rejected_statements, 1);
        assert_eq!(status.rejected.len(), 1);
        let why = &status.rejected[0];
        assert!(why.contains("ontology.ttl"), "{why}");
        assert!(why.contains("https://example.org/c1"), "{why}");
        assert!(why.contains(BAD_SOURCE), "{why}");
        let hits = store.search_labels("class 1", 10).await.unwrap();
        assert_eq!(
            hits.len(),
            1,
            "the class whose source was bad is still served"
        );
    }

    #[test]
    fn an_invalid_language_tag_rejects_its_statement() {
        let ttl = "<https://example.org/c> <http://purl.org/dc/terms/source> \"x\"@abcdefghij .\n\
                   <https://example.org/c> <http://purl.org/dc/terms/source> \"y\"@en .\n";
        let dir = bundle_dir(&[("ontology.ttl", ttl)]);
        let status = OxigraphStore::load_with_limits(dir.path(), QueryLimits::default()).status();
        assert!(status.available, "{:?}", status.error);
        assert_eq!((status.triples, status.rejected_statements), (1, 1));
    }

    #[test]
    fn a_valid_graph_rejects_nothing() {
        let dir = bundle_dir(&[(
            "ontology.ttl",
            &class_with_source(1, "https://example.org/a%5B0%5D"),
        )]);
        let status = OxigraphStore::load_with_limits(dir.path(), QueryLimits::default()).status();
        assert!(status.available);
        assert_eq!((status.triples, status.rejected_statements), (3, 0));
        assert_eq!(status.rejected, Vec::<String>::new());
    }

    #[test]
    fn a_syntax_error_still_refuses_the_graph() {
        let ttl = format!(
            "{}<https://example.org/c2> <urn:p> ",
            class_with_source(1, "https://example.org/a")
        );
        let dir = bundle_dir(&[("ontology.ttl", &ttl)]);
        let status = OxigraphStore::load_with_limits(dir.path(), QueryLimits::default()).status();
        assert!(!status.available);
        let err = status.error.unwrap();
        assert!(
            err.contains("graph load failed") && err.contains("ontology.ttl"),
            "{err}"
        );
    }

    #[test]
    fn more_bad_statements_than_the_cap_refuse_the_graph() {
        let ttl: String = (0..=MAX_REJECTED_STATEMENTS)
            .map(|n| class_with_source(n, BAD_SOURCE))
            .collect();
        let dir = bundle_dir(&[("ontology.ttl", &ttl)]);
        let status = OxigraphStore::load_with_limits(dir.path(), QueryLimits::default()).status();
        assert!(
            !status.available,
            "a mostly-invalid bundle must not be served"
        );
        let err = status.error.unwrap();
        assert!(err.contains("invalid statements"), "{err}");
        assert!(
            err.contains(BAD_SOURCE),
            "the first rejection is named: {err}"
        );
    }

    // --- only listed citation annotations are dropped; the rest refuses ------

    const PREFIXES: &str = "@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n\
        @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n\
        @prefix owl: <http://www.w3.org/2002/07/owl#> .\n\
        @prefix dc: <http://purl.org/dc/terms/> .\n\
        @prefix vc: <https://narrativegoldmine.com/ns/v1#> .\n\
        @prefix : <https://narrativegoldmine.com/class/> .\n";

    const BAD_CLASS: &str = "https://narrativegoldmine.com/class/bad[1]";

    fn load_prefixed(body: &str) -> loom_domain::GraphStatus {
        let ttl = format!("{PREFIXES}{body}");
        let dir = bundle_dir(&[("ontology.ttl", &ttl)]);
        OxigraphStore::load_with_limits(dir.path(), QueryLimits::default()).status()
    }

    fn assert_refused(status: &loom_domain::GraphStatus, needles: &[&str]) {
        assert!(
            !status.available,
            "a statement not on the drop list with an invalid term must refuse the graph; \
             served {} triples, left out {:?}",
            status.triples, status.rejected
        );
        let err = status.error.as_deref().unwrap_or_default();
        assert!(err.contains("refusing the whole graph"), "{err}");
        for n in needles {
            assert!(err.contains(n), "{err} lacks {n}");
        }
    }

    #[test]
    fn a_restriction_whose_filler_is_invalid_refuses_the_graph() {
        // The weakened axiom: without the filler, `:needs` would still be
        // served as a subclass of a restriction that restricts nothing.
        let status = load_prefixed(&format!(
            ":needs a owl:Class ; rdfs:subClassOf _:r1 .\n\
             _:r1 a owl:Restriction ; owl:onProperty vc:requires ;\n\
               owl:someValuesFrom <{BAD_CLASS}> .\n"
        ));
        assert_refused(&status, &["someValuesFrom", BAD_CLASS]);
    }

    #[test]
    fn a_class_declaration_with_an_invalid_subject_refuses_the_graph() {
        let status = load_prefixed(&format!(
            "<{BAD_CLASS}> a owl:Class ; rdfs:label \"Bad\"@en .\n\
             :fine a owl:Class .\n"
        ));
        assert_refused(&status, &[BAD_CLASS, "subject"]);
    }

    #[test]
    fn an_edge_into_a_class_whose_own_iri_is_invalid_still_refuses_the_graph() {
        // `vc:requires <bad>` alone refuses the graph (it is not on the drop
        // list), and the bad IRI is also a class's own IRI, whose declaration
        // (invalid subject) is refused; the edge is never served on its own.
        let status = load_prefixed(&format!(
            ":needs a owl:Class ; vc:requires <{BAD_CLASS}> .\n\
             <{BAD_CLASS}> a owl:Class .\n"
        ));
        assert_refused(&status, &[BAD_CLASS]);
    }

    #[test]
    fn an_invalid_predicate_refuses_the_graph() {
        let status = load_prefixed(":a a owl:Class ; <https://example.org/p[1]> \"x\" .\n");
        assert_refused(&status, &["predicate"]);
    }

    #[test]
    fn a_structural_predicate_refuses_the_graph_for_each_namespace() {
        for predicate in ["rdf:type", "rdfs:subClassOf", "owl:equivalentClass"] {
            let status = load_prefixed(&format!(":a {predicate} <{BAD_CLASS}> .\n"));
            assert_refused(&status, &[predicate_iri(predicate)]);
        }
    }

    fn predicate_iri(curie: &str) -> &'static str {
        match curie {
            "rdf:type" => "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
            "rdfs:subClassOf" => "http://www.w3.org/2000/01/rdf-schema#subClassOf",
            _ => "http://www.w3.org/2002/07/owl#equivalentClass",
        }
    }

    #[test]
    fn a_label_with_an_invalid_language_tag_refuses_the_graph() {
        // rdfs:label is structural: a class left without its label is damaged.
        let status = load_prefixed(":a a owl:Class ; rdfs:label \"x\"@abcdefghij .\n");
        assert_refused(&status, &["abcdefghij"]);
    }

    #[test]
    fn a_blank_node_subject_with_an_invalid_object_refuses_the_graph() {
        let status = load_prefixed(&format!(
            ":a a owl:Class .\n_:n dc:source <{BAD_SOURCE}> .\n"
        ));
        assert_refused(&status, &["blank node"]);
    }

    #[test]
    fn a_statement_that_would_lose_a_marker_refuses_the_graph() {
        // The deprecation, status, supersession and visibility predicates the
        // old denylist named: unlisted now, so each still refuses.
        for marker in [
            "https://narrativegoldmine.com/ns/v1#hasMaturity",
            "https://narrativegoldmine.com/ns/v1#validFrom",
            "https://narrativegoldmine.com/ns/v1#validUntil",
            "https://narrativegoldmine.com/ns/v1#supersessionReason",
            "https://narrativegoldmine.com/ns/v1#slug",
            "https://narrativegoldmine.com/ns/v1#visibility",
            "https://narrativegoldmine.com/ns/v1#status",
            "https://narrativegoldmine.com/ns/v1#public",
            "https://narrativegoldmine.com/ns/v1#private",
            "http://purl.org/dc/terms/isReplacedBy",
            "http://www.w3.org/ns/prov#wasRevisionOf",
            "http://www.w3.org/2002/07/owl#deprecated",
        ] {
            let status = load_prefixed(&format!(":a a owl:Class ; <{marker}> <{BAD_SOURCE}> .\n"));
            assert_refused(&status, &[marker]);
        }
        // A marker whose literal carries a bad language tag is refused too.
        let status =
            load_prefixed(":a a owl:Class ; vc:supersessionReason \"gone\"@abcdefghij .\n");
        assert_refused(&status, &["supersessionReason"]);
    }

    #[test]
    fn a_listed_annotation_with_an_invalid_language_tag_is_left_out() {
        let status = load_prefixed(
            ":a a owl:Class ; dc:source \"x\"@abcdefghij ;\n\
               dc:source \"y\"@en .\n",
        );
        assert!(status.available, "{:?}", status.error);
        assert_eq!((status.triples, status.rejected_statements), (2, 1));
    }

    #[test]
    fn a_bad_source_on_a_valid_class_is_served_with_one_statement_dropped() {
        let status = load_prefixed(&format!(
            ":a a owl:Class ; rdfs:label \"A\"@en ; dc:source <{BAD_SOURCE}> .\n"
        ));
        assert!(status.available, "{:?}", status.error);
        assert_eq!((status.triples, status.rejected_statements), (2, 1));
    }

    #[test]
    fn an_axiom_annotation_of_a_dropped_source_is_dropped_as_a_unit() {
        // ontomark's shape: dc:source on the class, and an owl:Axiom carrying
        // the source's locator, whose annotatedTarget is the same bad URL.
        let status = load_prefixed(&format!(
            ":a a owl:Class ; rdfs:label \"A\"@en ; dc:source <{BAD_SOURCE}> .\n\
             _:r2 a owl:Axiom ; owl:annotatedProperty dc:source ;\n\
               owl:annotatedSource :a ; owl:annotatedTarget <{BAD_SOURCE}> ;\n\
               vc:sourceLocator \"p. 4\" ; vc:sourceRel \"reference\" .\n"
        ));
        assert!(status.available, "{:?}", status.error);
        // Kept: the type and label. Left out: dc:source and the axiom's six.
        assert_eq!((status.triples, status.rejected_statements), (2, 7));
    }

    #[test]
    fn an_axiom_annotation_of_a_structural_property_refuses_the_graph() {
        let status = load_prefixed(&format!(
            ":a a owl:Class .\n\
             _:r2 a owl:Axiom ; owl:annotatedProperty rdfs:subClassOf ;\n\
               owl:annotatedSource :a ; owl:annotatedTarget <{BAD_CLASS}> .\n"
        ));
        assert_refused(&status, &["annotatedTarget", "rdf-schema#subClassOf"]);
    }

    #[test]
    fn an_axiom_annotation_of_a_marker_refuses_the_graph() {
        let status = load_prefixed(&format!(
            ":a a owl:Class .\n\
             _:r2 a owl:Axiom ; owl:annotatedProperty dc:isReplacedBy ;\n\
               owl:annotatedSource :a ; owl:annotatedTarget <{BAD_CLASS}> .\n"
        ));
        assert_refused(&status, &["annotatedTarget", "isReplacedBy"]);
    }

    #[test]
    fn an_axiom_annotation_that_something_refers_to_refuses_the_graph() {
        let status = load_prefixed(&format!(
            ":a a owl:Class ; vc:requires _:r2 .\n\
             _:r2 a owl:Axiom ; owl:annotatedProperty dc:source ;\n\
               owl:annotatedSource :a ; owl:annotatedTarget <{BAD_SOURCE}> .\n"
        ));
        assert_refused(&status, &["referred to"]);
    }

    /// An annotation of a bad `dc:source` with one part of it replaced.
    fn annotation(types: &str, property: &str, source: &str, target: &str) -> GraphStatus {
        load_prefixed(&format!(
            ":a a owl:Class .\n\
             _:r2 {types} {property} {source} {target} vc:sourceLocator \"p. 4\" .\n"
        ))
    }

    #[test]
    fn an_annotation_is_left_out_only_when_it_is_nothing_but_one_axiom_annotation() {
        // Each row breaks one condition of the rule and nothing else.
        let types = "a owl:Axiom ;";
        let property = "owl:annotatedProperty dc:source ;";
        let source = "owl:annotatedSource :a ;";
        let target = format!("owl:annotatedTarget <{BAD_SOURCE}> ;");
        let whole = annotation(types, property, source, &target);
        assert!(whole.available, "{:?}", whole.error);
        assert_eq!((whole.triples, whole.rejected_statements), (1, 5));

        let untyped = annotation("", property, source, &target);
        assert_refused(&untyped, &["not typed owl:Axiom"]);
        let other_type = annotation("a owl:Annotation ;", property, source, &target);
        assert_refused(&other_type, &["not typed owl:Axiom"]);
        // A second type says the node is something else as well.
        let second_type = annotation("a owl:Axiom, owl:Class ;", property, source, &target);
        assert_refused(&second_type, &["typed", "owl#Class"]);

        for two_or_none in ["", "owl:annotatedProperty dc:source, dc:references ;"] {
            let status = annotation(types, two_or_none, source, &target);
            assert_refused(&status, &["exactly one named owl:annotatedProperty"]);
        }
        for two_or_none in [
            "",
            "owl:annotatedSource :a, :b ;",
            "owl:annotatedSource \"a\" ;",
        ] {
            let status = annotation(types, property, two_or_none, &target);
            assert_refused(&status, &["exactly one named owl:annotatedSource"]);
        }
        let two_targets = annotation(
            types,
            property,
            source,
            &format!("owl:annotatedTarget <{BAD_SOURCE}>, <https://example.org/good> ;"),
        );
        assert_refused(&two_targets, &["exactly one owl:annotatedTarget"]);
    }

    // --- the drop rule is an allowlist: everything else refuses the graph ----

    #[test]
    fn a_bad_object_of_a_hierarchy_or_status_predicate_refuses_the_graph() {
        // Each of these was dropped silently under the old namespace denylist
        // and served `partial`.
        for predicate in [
            "<http://www.w3.org/2004/02/skos/core#broader>",
            "<https://narrativegoldmine.com/ns/v1#isPartOf>",
            "<https://narrativegoldmine.com/ns/v1#hasPart>",
            "<http://www.w3.org/ns/prov#wasDerivedFrom>",
            "<https://narrativegoldmine.com/ns/v1#supersededBy>",
            "<https://example.org/unknown-ns#cites>",
        ] {
            let status = load_prefixed(&format!(
                ":a a owl:Class .\n:a {predicate} <{BAD_CLASS}> .\n"
            ));
            assert_refused(&status, &[BAD_CLASS, predicate.trim_matches(['<', '>'])]);
        }
    }

    #[test]
    fn an_invalid_datatype_iri_refuses_the_graph_whatever_the_predicate() {
        let bad = "urn:bad[1]";
        for predicate in [
            "rdfs:label",
            "dc:source",
            "<https://example.org/unknown-ns#cites>",
        ] {
            let status = load_prefixed(&format!(":a a owl:Class ; {predicate} \"1\"^^<{bad}> .\n"));
            assert_refused(&status, &[bad, "datatype"]);
        }
    }

    #[test]
    fn a_bad_object_of_each_listed_predicate_is_still_left_out_and_recorded() {
        for predicate in DROPPABLE_OBJECT_PREDICATES {
            let store = load_store(&format!(
                ":a a owl:Class ; rdfs:label \"A\"@en ; <{predicate}> <{BAD_SOURCE}> .\n"
            ));
            let status = store.status();
            assert!(status.available, "{predicate}: {:?}", status.error);
            assert_eq!(
                (status.triples, status.rejected_statements, status.partial),
                (2, 1, true),
                "{predicate}"
            );
            let all = store.rejected_statements();
            assert_eq!(all.len(), 1, "{predicate}");
            assert_eq!(all[0].predicate, format!("<{predicate}>"));
            assert_eq!(all[0].object, format!("<{BAD_SOURCE}>"));
        }
    }

    #[test]
    fn an_invalid_language_tag_is_left_out_only_on_a_listed_predicate() {
        let listed = load_prefixed(":a a owl:Class ; dc:source \"x\"@abcdefghij .\n");
        assert!(listed.available, "{:?}", listed.error);
        assert_eq!((listed.triples, listed.rejected_statements), (1, 1));
        let unlisted = load_prefixed(
            ":a a owl:Class ; <http://www.w3.org/2004/02/skos/core#prefLabel> \"x\"@abcdefghij .\n",
        );
        assert_refused(&unlisted, &["abcdefghij"]);
    }

    /// The lenient parser lets one through when the datatype is a full IRI.
    #[test]
    fn a_lang_string_without_a_tag_is_left_out_only_on_a_listed_predicate() {
        let untagged = "\"x\"^^<http://www.w3.org/1999/02/22-rdf-syntax-ns#langString>";
        let listed = load_prefixed(&format!(":a a owl:Class ; dc:source {untagged} .\n"));
        assert!(listed.available, "{:?}", listed.error);
        assert_eq!((listed.triples, listed.rejected_statements), (1, 1));
        let unlisted = load_prefixed(&format!(":a a owl:Class ; rdfs:label {untagged} .\n"));
        assert_refused(&unlisted, &["without a language tag"]);
    }

    #[test]
    fn an_axiom_annotation_is_left_out_only_if_every_part_of_it_is_citation_detail() {
        // The same shape that is dropped as a unit for a listed property and
        // citation detail, refused when it qualifies an unlisted property or
        // carries a statement that is not citation detail.
        let axiom = |property: &str, extra: &str| {
            load_prefixed(&format!(
                ":a a owl:Class .\n\
                 _:r2 a owl:Axiom ; owl:annotatedProperty {property} ;\n\
                   owl:annotatedSource :a ; owl:annotatedTarget <{BAD_SOURCE}> {extra}.\n"
            ))
        };
        let ok = axiom(
            "dc:source",
            "; vc:sourceLocator \"p. 4\" ; vc:sourceRel \"x\" ",
        );
        assert!(ok.available, "{:?}", ok.error);
        assert_eq!((ok.triples, ok.rejected_statements), (1, 6));
        assert_refused(
            &axiom("<http://www.w3.org/2004/02/skos/core#broader>", ""),
            &["annotatedTarget"],
        );
        assert_refused(
            &axiom("dc:source", "; vc:supersededBy :b "),
            &["annotatedTarget"],
        );
    }

    // --- the served graph's digest and the full list of what was left out ----

    fn load_store(body: &str) -> OxigraphStore {
        let ttl = format!("{PREFIXES}{body}");
        let dir = bundle_dir(&[("ontology.ttl", &ttl)]);
        OxigraphStore::load_with_limits(dir.path(), QueryLimits::default())
    }

    const WITH_RESTRICTION: &str =
        ":needs a owl:Class ; rdfs:subClassOf _:r1 ; dc:source <https://example.org/a%5B0%5D> .\n\
         _:r1 a owl:Restriction ; owl:onProperty vc:requires ; owl:someValuesFrom :other .\n\
         :other a owl:Class .\n";

    #[test]
    fn the_served_digest_is_stable_across_loads_of_the_same_bytes() {
        // The restriction is a blank node, whose label the parser makes up
        // afresh on each load; the digest must not depend on it.
        let first = load_store(WITH_RESTRICTION).status().served_graph_digest;
        let second = load_store(WITH_RESTRICTION).status().served_graph_digest;
        let digest = first.clone().expect("a loaded graph has a digest");
        assert!(
            digest.starts_with("sha256:") && digest.len() == "sha256:".len() + 64,
            "{digest}"
        );
        assert_eq!(first, second);
    }

    #[test]
    fn the_served_digest_differs_when_a_statement_is_left_out() {
        let kept = load_store(&format!(
            "{WITH_RESTRICTION}:a a owl:Class ; dc:source <https://example.org/a%5B1%5D> .\n"
        ))
        .status();
        let left_out = load_store(&format!(
            "{WITH_RESTRICTION}:a a owl:Class ; dc:source <https://example.org/a[1]> .\n"
        ))
        .status();
        assert_eq!(kept.rejected_statements, 0);
        assert_eq!(left_out.rejected_statements, 1);
        assert_ne!(kept.served_graph_digest, left_out.served_graph_digest);
        // What is served is what the digest covers: the same bundle without the
        // bad statement has the digest of the bundle with it left out.
        let without = load_store(&format!("{WITH_RESTRICTION}:a a owl:Class .\n")).status();
        assert_eq!(left_out.served_graph_digest, without.served_graph_digest);
    }

    #[test]
    fn an_unavailable_graph_has_no_digest_and_is_not_partial() {
        let status = load_prefixed(&format!(":a <{BAD_CLASS}> \"x\" .\n"));
        assert!(!status.available);
        assert_eq!(status.served_graph_digest, None);
        assert!(!status.partial);
    }

    #[test]
    fn a_clean_graph_is_not_partial() {
        let status = load_store(WITH_RESTRICTION).status();
        assert!(!status.partial);
        assert_eq!(status.rejected_statements, 0);
    }

    #[test]
    fn every_left_out_statement_is_kept_in_full_and_the_graph_is_partial() {
        use std::fmt::Write as _;
        let mut body = String::new();
        for n in 0..12 {
            writeln!(body, ":a dc:source <https://example.org/bad[{n}]> .").unwrap();
        }
        let store = load_store(&format!(":a a owl:Class .\n{body}"));
        let status = store.status();
        assert!(status.available, "{:?}", status.error);
        assert_eq!(status.rejected_statements, 12);
        assert!(status.partial);
        assert_eq!(
            status.rejected.len(),
            REJECTED_SAMPLES,
            "samples stay brief"
        );
        let all = store.rejected_statements();
        assert_eq!(all.len(), 12);
        for (n, r) in all.iter().enumerate() {
            assert_eq!(r.file, "ontology.ttl");
            assert_eq!(r.subject, "<https://narrativegoldmine.com/class/a>");
            assert_eq!(r.predicate, "<http://purl.org/dc/terms/source>");
            assert_eq!(r.object, format!("<https://example.org/bad[{n}]>"));
            assert!(r.reason.contains("invalid IRI"), "{r:?}");
        }
    }

    #[test]
    fn a_dropped_axiom_annotation_is_recorded_with_stable_blank_node_names() {
        let store = load_store(&format!(
            ":a a owl:Class ; dc:source <{BAD_SOURCE}> .\n\
             _:r2 a owl:Axiom ; owl:annotatedProperty dc:source ;\n\
               owl:annotatedSource :a ; owl:annotatedTarget <{BAD_SOURCE}> .\n"
        ));
        let all = store.rejected_statements();
        // dc:source, plus the annotation's type, property, source and target.
        assert_eq!(all.len(), 5, "{all:?}");
        let annotation: Vec<_> = all.iter().filter(|r| r.subject.starts_with("_:")).collect();
        assert_eq!(annotation.len(), 4, "{all:?}");
        assert!(annotation.iter().all(|r| r.subject == "_:b0"), "{all:?}");
        // The target names its own invalid IRI; the other three say they went
        // with the annotation.
        let with = annotation
            .iter()
            .filter(|r| r.reason.contains("axiom annotation"))
            .count();
        assert_eq!(with, 3, "{all:?}");
    }
}
