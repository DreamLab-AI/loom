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

use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use oxigraph::io::RdfFormat;
use oxigraph::model::Term;
use oxigraph::sparql::{CancellationToken, QueryEvaluationError, QueryResults, SparqlEvaluator};
use oxigraph::store::Store;
use regex::Regex;
use tokio::sync::{oneshot, Semaphore};
use tokio::time::Instant;

use loom_domain::{GraphStatus, GraphStore, Iri, LabelHit, LoomError, SparqlResult};

pub mod shape;

/// The DDD BC24 I11 published-ontology allowlist. NEVER a glob.
const ALLOWLIST: [&str; 2] = ["ontology.ttl", "ontology-inferred.ttl"];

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
    if forbidden_re().is_match(query) {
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

/// In-process read-truth store loaded from the mirrored generation.
pub struct OxigraphStore {
    store: Option<Store>,
    loaded_files: Vec<String>,
    triples: usize,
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
        for name in ALLOWLIST {
            let path = dir.join(name);
            if !path.exists() {
                continue;
            }
            let file = match File::open(&path) {
                Ok(f) => f,
                Err(e) => return Self::failed(format!("graph load failed: {e}"), limits),
            };
            if let Err(e) = store.load_from_reader(RdfFormat::Turtle, BufReader::new(file)) {
                return Self::failed(format!("graph load failed: {e}"), limits);
            }
            loaded.push((*name).to_owned());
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
        Self {
            store: Some(store),
            loaded_files: loaded,
            triples,
            error: None,
            limits,
            slots: Arc::new(Semaphore::new(limits.max_concurrent.max(1))),
            search_slots: Arc::new(Semaphore::new(limits.max_concurrent.max(1))),
        }
    }

    fn failed(error: String, limits: QueryLimits) -> Self {
        Self {
            store: None,
            loaded_files: Vec::new(),
            triples: 0,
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
        OxigraphStore {
            store: Some(store),
            loaded_files: vec!["inline.ttl".to_owned()],
            triples,
            error: None,
            limits,
            slots: Arc::new(Semaphore::new(limits.max_concurrent.max(1))),
            search_slots: Arc::new(Semaphore::new(limits.max_concurrent.max(1))),
        }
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
}
