//! The shape guard: static checks on a parsed query, run before it evaluates.
//!
//! WHY. A deadline can only stop a query at a point where the evaluator looks
//! at its cancellation token, which is each read from the store. Work a query
//! does between two reads, or without any read at all, cannot be stopped. The
//! guard refuses the shapes found to do unbounded work there. Each rule below
//! answers a query that was run and seen to outlast its cancellation or to
//! exhaust memory.
//!
//! WHAT. Seven rules, all `LoomError::BadQuery` when broken, after one that is
//! not about cost: no `SERVICE`, anywhere in the query. The Loom answers from its
//! own store and sends no query to an address a caller names. The keyword scan in
//! the crate root refuses the plain spellings early, but it cannot tell
//! `SERVICE:x { }` (a call to a prefixed address) from a prefix label; the parsed
//! query has one spelling.
//!
//! 1. Cross width ([`MAX_CROSS_WIDTH`]). A join of pattern groups that share
//!    no variable is evaluated by collecting one side in memory and
//!    multiplying it by each row of the other, with no read in between. Two
//!    groups stop within milliseconds; with three or more the collected side
//!    is itself a product (a four-way product over 4,000 triples was still
//!    running minutes after it was cancelled). [`cross_width`] counts the
//!    independent groups a query multiplies:
//!    - a pattern counts when it can yield more than one row, whether or not
//!      it names a variable (`VALUES` with two rows, a `UNION`);
//!    - two patterns are one group only when they share a variable that is
//!      certainly bound on both sides, which is the test the optimiser uses to
//!      find a join key. A variable that an `OPTIONAL`, a `BIND`, a `UNION`
//!      branch or an `UNDEF` may leave unbound links nothing;
//!    - joining a group to another fuses one factor of each, so their other
//!      factors still count;
//!    - subqueries, `OPTIONAL`, `UNION`, `MINUS` and `LATERAL` are followed,
//!      and so is the pattern inside an `EXISTS` wherever its expression sits.
//!      An `EXISTS` runs once per row of its host, as a `LATERAL` does;
//!    - a property path may not be multiplied at all. Its rows are worked out
//!      up front, so a product with one reads nothing: two unlinked paths over
//!      16,000 triples held a slot more than 15 s past their deadline;
//!    - a pattern that yields one row (aggregates with no `GROUP BY`, or a
//!      `LIMIT` of one) multiplies nothing. What it reads is scored on its
//!      own.
//! 2. Rows made without the store ([`MAX_FREE_ROWS`]). `VALUES` blocks and
//!    unions of empty groups multiply with no read at all, so no deadline
//!    applies to them. The product of every such source in the query is
//!    capped.
//! 3. Computed value size ([`MAX_VALUE_BYTES`]). `BIND(CONCAT(?v, ?v) AS ?w)`
//!    chained thirty times builds a multi-gigabyte string without a read. An
//!    upper bound on the size of every computed value is derived (a stored
//!    value is taken as [`STORED_VALUE_BYTES`]) and capped. A `GROUP_CONCAT`
//!    has no bound, since its size follows the data, so its result may be
//!    selected but not used in a further expression: 8,000,000 labels joined
//!    into 150 MB, copied fifteen times and hashed ten, ran 73 s past its
//!    cancellation at 4.8 GB, from 520 bytes of query.
//! 4. Pattern count ([`MAX_PATTERNS`]). Planning a join has no cancellation
//!    and its cost climbs steeply with the number of operands: measured past a
//!    300 ms deadline, 50 joined patterns finished in time, 100 held the slot
//!    0.3 to 0.7 s longer and 200 held it 8 to 13 s longer, for plain
//!    patterns, groups and `OPTIONAL`s alike.
//! 5. No sequence inside a path closure. `?a (ex:p/^ex:p)+ ?b` relates every
//!    pair of nodes that share a neighbour and closes over that; it ran 2 s
//!    past its cancellation on 16,000 triples. `ex:p+`, `(ex:p|ex:q)*` and
//!    `^ex:p*` are served.
//! 6. Values kept per row ([`MAX_BOUND_BYTES`]). Every distinct value a
//!    `BIND` or a `SELECT` expression builds is kept until the query ends,
//!    where the same value in a `FILTER` is dropped at once. A 56 KB value
//!    bound for each of 16,000 triples was 894 MB. Such a value is capped
//!    well below rule 3, and a query that multiplies two groups may not bind
//!    the result of a function call at all: 40 bytes for each row of a
//!    two-way product was 0.74 GB within a 5 s deadline.
//! 7. Work per row ([`MAX_ROW_WORK`], [`MAX_PRODUCT_ROW_WORK`]). Rule 3 caps
//!    the largest value, not how often it is read. Five hundred hashes of a
//!    59 KB value for each of 1,000 `VALUES` rows ran 66 s past cancellation
//!    with no store read. The sizes of the arguments of every function call
//!    in the query are summed and capped, lower when two groups are
//!    multiplied, since one read then yields a row for each collected one.
//!
//! WHAT IT IS NOT. Not a cost model and not a memory bound. A connected query
//! can still be expensive, and a query that buffers many rows (an `ORDER BY`
//! over a large result) still uses memory in proportion: the deadline and the
//! slot cap are what bound those. The rules stop amplification that a few
//! hundred bytes of query text could otherwise buy. Rules 6 and 7 limit a
//! cost per row and leave the number of rows to the deadline: the largest
//! `BIND` still served, over all 282,000 triples of the real closure, added
//! about 320 MB.
//!
//! The walkers recurse as deep as the query nests, and a long chain of joins
//! nests deeply. [`check`] is meant to be called on the query thread, which
//! has a large stack; the length and nesting caps in the crate root keep it
//! within that.

use std::collections::{BTreeMap, BTreeSet};

use spargebra::algebra::{
    AggregateExpression, AggregateFunction, Expression, Function, GraphPattern, OrderExpression,
    PropertyPathExpression,
};
use spargebra::term::{NamedNodePattern, TermPattern, TriplePattern, Variable};
use spargebra::{Query, SparqlParser};

use loom_domain::LoomError;

/// The widest cross product served: two groups. See the module docs.
pub const MAX_CROSS_WIDTH: usize = 2;

/// The most patterns a query may hold: triple and path patterns, plus every
/// operator over them (a join, an OPTIONAL, a BIND, a subquery).
pub const MAX_PATTERNS: usize = 64;

/// The most rows a query may make without reading the store: the product of
/// its `VALUES` blocks and store-free unions.
pub const MAX_FREE_ROWS: u64 = 1_000;

/// The largest value, in bytes, an expression may be able to build.
pub const MAX_VALUE_BYTES: u64 = 64 * 1024;

/// The size assumed for a value read from the store. With
/// [`MAX_VALUE_BYTES`] this allows 64 copies of a stored value in one string.
pub const STORED_VALUE_BYTES: u64 = 1024;

/// The size of a number, a boolean, a date or a hash (SHA-512 in hex).
const SMALL_VALUE_BYTES: u64 = 128;

/// The largest value, in bytes, a `BIND` or a `SELECT` expression may be able
/// to build. Each distinct one is kept until the query ends.
pub const MAX_BOUND_BYTES: u64 = 4 * 1024;

/// The most bytes the function calls of a query may be able to read for one
/// row: the sum, over every call, of the sizes of its arguments.
pub const MAX_ROW_WORK: u64 = 64 * 1024;

/// The same, for a query that multiplies two groups. One read then yields as
/// many rows as the collected side holds.
pub const MAX_PRODUCT_ROW_WORK: u64 = 16 * 1024;

/// How many rows a `GROUP_CONCAT` is assumed to join. Its real size follows
/// the data and is built one store read at a time; the factor only stops its
/// result being fed back into a growing expression.
const GROUP_CONCAT_ROWS: u64 = 4;

/// Passes allowed for computed sizes to settle. Values defined in evaluation
/// order settle in one.
const GROWTH_PASSES: usize = 16;

/// Apply every rule to a query. Also rejects a query that does not parse.
pub fn check(query: &str) -> Result<(), LoomError> {
    let parsed = parse(query)?;
    let pattern = root(&parsed);

    let survey = Survey::of(pattern);
    if survey.service {
        return Err(LoomError::BadQuery(
            "SERVICE is not served: the Loom answers from its own store only".to_owned(),
        ));
    }
    let patterns = survey.patterns;
    if patterns > MAX_PATTERNS {
        return Err(LoomError::BadQuery(format!(
            "the query holds {patterns} patterns and operators; at most {MAX_PATTERNS} are served"
        )));
    }
    if survey.closed_sequence {
        return Err(LoomError::BadQuery(
            "a property path repeats a sequence (such as (p/q)+ or (p/q)*);              only a predicate, an inverse or alternatives of them may be repeated"
                .to_owned(),
        ));
    }

    let width = widest(pattern);
    if width > MAX_CROSS_WIDTH {
        return Err(LoomError::BadQuery(format!(
            "the query multiplies {width} groups of patterns that share no bound variable \
             (a cross product); at most {MAX_CROSS_WIDTH} are served, and none that \
             includes a property path. Link the groups with a shared variable"
        )));
    }

    let rows = free_rows(pattern);
    if rows > MAX_FREE_ROWS {
        return Err(LoomError::BadQuery(format!(
            "the query makes up to {rows} rows from VALUES blocks and empty groups alone; \
             at most {MAX_FREE_ROWS} are served"
        )));
    }

    let sizing = Growth {
        base: base_bytes(&parsed),
        ..Growth::default()
    };
    let Some(growth) = sizing.settle(pattern) else {
        return Err(LoomError::BadQuery(
            "computed values are chained too deeply to bound their size".to_owned(),
        ));
    };
    growth.verdict(width >= MAX_CROSS_WIDTH)
}

/// How many independent pattern groups the query multiplies (rule 1).
pub fn cross_width(query: &str) -> Result<usize, LoomError> {
    Ok(widest(root(&parse(query)?)))
}

fn parse(query: &str) -> Result<Query, LoomError> {
    SparqlParser::new()
        .parse_query(query)
        .map_err(|e| LoomError::BadQuery(e.to_string()))
}

fn root(query: &Query) -> &GraphPattern {
    match query {
        Query::Select { pattern, .. }
        | Query::Construct { pattern, .. }
        | Query::Describe { pattern, .. }
        | Query::Ask { pattern, .. } => pattern,
    }
}

/// The length of the query's `BASE`, which `IRI()` resolves a relative
/// address against.
fn base_bytes(query: &Query) -> u64 {
    match query {
        Query::Select { base_iri, .. }
        | Query::Construct { base_iri, .. }
        | Query::Describe { base_iri, .. }
        | Query::Ask { base_iri, .. } => base_iri.as_ref().map_or(0, |b| b.as_str().len() as u64),
    }
}

// -- rule 1: cross width ------------------------------------------------------

/// The variables a pattern certainly binds, its cross width, and whether it
/// holds a property path.
#[derive(Default)]
struct Shape {
    bound: BTreeSet<String>,
    width: usize,
    path: bool,
}

/// The width of two unlinked shapes multiplied together. A product that
/// includes a property path is scored past the limit whatever its size.
fn multiplied(a: &Shape, b: &Shape) -> usize {
    let width = a.width + b.width;
    if a.width > 0 && b.width > 0 && (a.path || b.path) {
        width.max(MAX_CROSS_WIDTH + 1)
    } else {
        width
    }
}

/// Joining two groups on a shared variable fuses one factor of each.
fn fuse(a: usize, b: usize) -> usize {
    if a > 0 && b > 0 {
        a + b - 1
    } else {
        a + b
    }
}

impl Shape {
    /// A triple or path pattern: it yields many rows exactly when it has a
    /// variable, and it binds every variable it names.
    fn leaf(bound: BTreeSet<String>, path: bool) -> Self {
        let width = usize::from(!bound.is_empty());
        Self { bound, width, path }
    }

    fn linked_to(&self, other: &Self) -> bool {
        self.bound.iter().any(|v| other.bound.contains(v))
    }

    /// The width of `self` with `inner` evaluated once per row of it (an
    /// OPTIONAL, a LATERAL, an EXISTS).
    fn width_with_per_row(&self, inner: &Self) -> usize {
        if self.linked_to(inner) {
            fuse(self.width, inner.width)
        } else {
            multiplied(self, inner)
        }
    }

    /// Widen `self` for the `EXISTS` patterns its expressions hold. Each is
    /// scored against the host alone: two of them never run inside each other.
    fn with_exists(mut self, exists: &[Self]) -> Self {
        self.width = exists
            .iter()
            .map(|e| self.width_with_per_row(e))
            .fold(self.width, usize::max);
        self.path |= exists.iter().any(|e| e.path);
        self
    }
}

// One arm per algebra operator, with no wildcard: splitting the match would
// hide which operators are covered.
#[allow(clippy::too_many_lines)]
fn shape(pattern: &GraphPattern) -> Shape {
    match pattern {
        GraphPattern::Bgp { .. }
        | GraphPattern::Path { .. }
        | GraphPattern::Join { .. }
        | GraphPattern::Filter { .. } => {
            let (mut operands, mut exists) = (Vec::new(), Vec::new());
            join_operands(pattern, &mut operands, &mut exists);
            joined(operands).with_exists(&exists)
        }
        // The right side may not match, so only the left side's variables are
        // certainly bound afterwards.
        GraphPattern::LeftJoin {
            left,
            right,
            expression,
        } => {
            let mut exists = Vec::new();
            if let Some(e) = expression {
                exists_in(e, &mut exists);
            }
            let (l, r) = (shape(left), shape(right));
            let width = l.width_with_per_row(&r);
            Shape {
                bound: l.bound,
                width,
                path: l.path || r.path,
            }
            .with_exists(&exists)
        }
        // LATERAL (which oxigraph enables) runs its right side once per left
        // row, and keeps only rows where it matched.
        GraphPattern::Lateral { left, right } => {
            let (l, r) = (shape(left), shape(right));
            let width = l.width_with_per_row(&r);
            Shape {
                path: l.path || r.path,
                bound: l.bound.into_iter().chain(r.bound).collect(),
                width,
            }
        }
        // Either branch may supply a row, so a variable is certain only when
        // both bind it; and two branches are two rows even with no variable.
        GraphPattern::Union { left, right } => {
            let (l, r) = (shape(left), shape(right));
            Shape {
                width: l.width.max(r.width).max(1),
                bound: l.bound.intersection(&r.bound).cloned().collect(),
                path: l.path || r.path,
            }
        }
        // The right side is evaluated in full but only removes rows.
        GraphPattern::Minus { left, right } => {
            let (l, r) = (shape(left), shape(right));
            Shape {
                bound: l.bound,
                width: l.width.max(r.width),
                path: l.path || r.path,
            }
        }
        GraphPattern::Graph { name, inner } | GraphPattern::Service { name, inner, .. } => {
            let mut s = shape(inner);
            if let NamedNodePattern::Variable(v) = name {
                s.bound.insert(v.as_str().to_owned());
                s.width = s.width.max(1);
            }
            s
        }
        // A BIND whose expression fails leaves its variable unbound, so the
        // variable links nothing.
        GraphPattern::Extend {
            inner, expression, ..
        } => {
            let mut exists = Vec::new();
            exists_in(expression, &mut exists);
            shape(inner).with_exists(&exists)
        }
        GraphPattern::Values {
            variables,
            bindings,
        } => Shape {
            bound: variables
                .iter()
                .enumerate()
                .filter(|(i, _)| {
                    !bindings.is_empty() && bindings.iter().all(|row| row[*i].is_some())
                })
                .map(|(_, v)| v.as_str().to_owned())
                .collect(),
            width: usize::from(bindings.len() > 1),
            path: false,
        },
        GraphPattern::OrderBy { inner, expression } => {
            let mut exists = Vec::new();
            for e in expression {
                let (OrderExpression::Asc(e) | OrderExpression::Desc(e)) = e;
                exists_in(e, &mut exists);
            }
            shape(inner).with_exists(&exists)
        }
        // At most one row: nothing to multiply. What is inside is scored on
        // its own by `widest`.
        GraphPattern::Slice { inner, .. } if single_row(pattern) => Shape {
            bound: shape(inner).bound,
            width: 0,
            path: false,
        },
        GraphPattern::Distinct { inner }
        | GraphPattern::Reduced { inner }
        | GraphPattern::Slice { inner, .. } => shape(inner),
        // A subquery exposes only what it projects, but costs what it computes.
        GraphPattern::Project { inner, variables } => {
            let s = shape(inner);
            Shape {
                bound: variables
                    .iter()
                    .map(|v| v.as_str().to_owned())
                    .filter(|v| s.bound.contains(v))
                    .collect(),
                width: s.width,
                path: s.path,
            }
        }
        // Grouping keys keep their binding; an aggregate may fail and leave
        // its variable unbound.
        GraphPattern::Group {
            inner,
            variables,
            aggregates,
        } => {
            if single_row(pattern) {
                return Shape::default();
            }
            let s = grouped(inner, aggregates);
            Shape {
                bound: variables
                    .iter()
                    .map(|v| v.as_str().to_owned())
                    .filter(|v| s.bound.contains(v))
                    .collect(),
                width: s.width,
                path: s.path,
            }
        }
    }
}

/// The shape of what a `GROUP BY` reads: its pattern, with the `EXISTS`
/// patterns its aggregates hold.
fn grouped(inner: &GraphPattern, aggregates: &[(Variable, AggregateExpression)]) -> Shape {
    let mut exists = Vec::new();
    for (_, aggregate) in aggregates {
        if let AggregateExpression::FunctionCall { expr, .. } = aggregate {
            exists_in(expr, &mut exists);
        }
    }
    shape(inner).with_exists(&exists)
}

/// Whether a pattern yields at most one row whatever it reads: aggregates
/// with no `GROUP BY`, or a `LIMIT` of one. Such a pattern multiplies nothing.
fn single_row(pattern: &GraphPattern) -> bool {
    match pattern {
        GraphPattern::Group { variables, .. } => variables.is_empty(),
        GraphPattern::Slice { length, .. } => length.is_some_and(|n| n <= 1),
        _ => false,
    }
}

/// The widest product anywhere in the query: its own width, and the width of
/// what each single-row pattern reads, which that pattern hides from its host.
fn widest(pattern: &GraphPattern) -> usize {
    let mut width = shape(pattern).width;
    hidden_widths(pattern, &mut width);
    width
}

fn hidden_widths(pattern: &GraphPattern, width: &mut usize) {
    match pattern {
        GraphPattern::Group {
            inner, aggregates, ..
        } if single_row(pattern) => *width = (*width).max(grouped(inner, aggregates).width),
        GraphPattern::Slice { inner, .. } if single_row(pattern) => {
            *width = (*width).max(shape(inner).width);
        }
        _ => {}
    }
    let (inner, expressions) = parts(pattern);
    let mut held = Vec::new();
    for e in expressions {
        exists_patterns(e, &mut held);
    }
    for p in inner.into_iter().chain(held) {
        hidden_widths(p, width);
    }
}

/// Collect the shape of every `EXISTS` pattern in an expression.
fn exists_in(expression: &Expression, out: &mut Vec<Shape>) {
    let mut patterns = Vec::new();
    exists_patterns(expression, &mut patterns);
    out.extend(patterns.into_iter().map(shape));
}

/// Flatten a join into the operands the optimiser is free to reorder: each
/// triple or path pattern on its own, and anything else as one operand. A
/// FILTER restricts rows but joins nothing, so it is looked through; the
/// `EXISTS` patterns in its expression are collected into `exists`.
fn join_operands(pattern: &GraphPattern, out: &mut Vec<Shape>, exists: &mut Vec<Shape>) {
    match pattern {
        GraphPattern::Join { left, right } => {
            join_operands(left, out, exists);
            join_operands(right, out, exists);
        }
        GraphPattern::Filter { inner, expr } => {
            exists_in(expr, exists);
            join_operands(inner, out, exists);
        }
        GraphPattern::Bgp { patterns } => {
            out.extend(patterns.iter().map(|t| Shape::leaf(triple_vars(t), false)));
        }
        GraphPattern::Path {
            subject, object, ..
        } => {
            let mut vars = BTreeSet::new();
            term_var(subject, &mut vars);
            term_var(object, &mut vars);
            out.push(Shape::leaf(vars, true));
        }
        other => out.push(shape(other)),
    }
}

/// Group join operands by shared bound variable. Unrelated groups multiply,
/// so their widths add; within a group each operand fuses one of its factors
/// with the group and brings the rest along.
fn joined(operands: Vec<Shape>) -> Shape {
    let mut groups: Vec<Shape> = Vec::new();
    for operand in operands {
        let (linked, apart): (Vec<Shape>, Vec<Shape>) =
            groups.into_iter().partition(|g| g.linked_to(&operand));
        groups = apart;
        let mut merged = operand;
        for g in linked {
            merged.width = fuse(merged.width, g.width);
            merged.path |= g.path;
            merged.bound.extend(g.bound);
        }
        groups.push(merged);
    }
    let mut width: usize = groups.iter().map(|g| g.width).sum();
    let multiplying = || groups.iter().filter(|g| g.width > 0);
    if multiplying().count() > 1 && multiplying().any(|g| g.path) {
        width = width.max(MAX_CROSS_WIDTH + 1);
    }
    Shape {
        width,
        path: groups.iter().any(|g| g.path),
        bound: groups.into_iter().flat_map(|g| g.bound).collect(),
    }
}

fn triple_vars(t: &TriplePattern) -> BTreeSet<String> {
    let mut vars = BTreeSet::new();
    term_var(&t.subject, &mut vars);
    if let NamedNodePattern::Variable(v) = &t.predicate {
        vars.insert(v.as_str().to_owned());
    }
    term_var(&t.object, &mut vars);
    vars
}

/// A blank node in a pattern is a variable that cannot be projected.
fn term_var(term: &TermPattern, vars: &mut BTreeSet<String>) {
    match term {
        TermPattern::Variable(v) => {
            vars.insert(v.as_str().to_owned());
        }
        TermPattern::BlankNode(b) => {
            vars.insert(format!("_:{}", b.as_str()));
        }
        _ => {}
    }
}

// -- the walk shared by the rules ---------------------------------------------

/// The patterns and expressions directly inside a pattern. Every variant is
/// named, so a new one cannot be skipped.
fn parts(pattern: &GraphPattern) -> (Vec<&GraphPattern>, Vec<&Expression>) {
    match pattern {
        GraphPattern::Bgp { .. } | GraphPattern::Path { .. } | GraphPattern::Values { .. } => {
            (Vec::new(), Vec::new())
        }
        GraphPattern::Join { left, right }
        | GraphPattern::Lateral { left, right }
        | GraphPattern::Union { left, right }
        | GraphPattern::Minus { left, right } => (vec![&**left, &**right], Vec::new()),
        GraphPattern::LeftJoin {
            left,
            right,
            expression,
        } => (vec![&**left, &**right], expression.iter().collect()),
        GraphPattern::Filter { inner, expr } => (vec![&**inner], vec![expr]),
        GraphPattern::Extend {
            inner, expression, ..
        } => (vec![&**inner], vec![expression]),
        GraphPattern::OrderBy { inner, expression } => (
            vec![&**inner],
            expression
                .iter()
                .map(|e| {
                    let (OrderExpression::Asc(e) | OrderExpression::Desc(e)) = e;
                    e
                })
                .collect(),
        ),
        GraphPattern::Group {
            inner, aggregates, ..
        } => (
            vec![&**inner],
            aggregates
                .iter()
                .filter_map(|(_, a)| match a {
                    AggregateExpression::CountSolutions { .. } => None,
                    AggregateExpression::FunctionCall { expr, .. } => Some(expr),
                })
                .collect(),
        ),
        GraphPattern::Graph { inner, .. }
        | GraphPattern::Service { inner, .. }
        | GraphPattern::Distinct { inner }
        | GraphPattern::Reduced { inner }
        | GraphPattern::Slice { inner, .. }
        | GraphPattern::Project { inner, .. } => (vec![&**inner], Vec::new()),
    }
}

/// The patterns held by `EXISTS` anywhere in an expression. Every variant is
/// named, so a new one cannot slip past unscored.
fn exists_patterns<'a>(expression: &'a Expression, out: &mut Vec<&'a GraphPattern>) {
    match expression {
        Expression::Exists(pattern) => out.push(pattern),
        Expression::NamedNode(_)
        | Expression::Literal(_)
        | Expression::Variable(_)
        | Expression::Bound(_) => {}
        Expression::UnaryPlus(a) | Expression::UnaryMinus(a) | Expression::Not(a) => {
            exists_patterns(a, out);
        }
        Expression::Or(a, b)
        | Expression::And(a, b)
        | Expression::Equal(a, b)
        | Expression::SameTerm(a, b)
        | Expression::Greater(a, b)
        | Expression::GreaterOrEqual(a, b)
        | Expression::Less(a, b)
        | Expression::LessOrEqual(a, b)
        | Expression::Add(a, b)
        | Expression::Subtract(a, b)
        | Expression::Multiply(a, b)
        | Expression::Divide(a, b) => {
            exists_patterns(a, out);
            exists_patterns(b, out);
        }
        Expression::If(a, b, c) => {
            exists_patterns(a, out);
            exists_patterns(b, out);
            exists_patterns(c, out);
        }
        Expression::In(a, rest) => {
            exists_patterns(a, out);
            for e in rest {
                exists_patterns(e, out);
            }
        }
        Expression::Coalesce(all) | Expression::FunctionCall(_, all) => {
            for e in all {
                exists_patterns(e, out);
            }
        }
    }
}

// -- SERVICE, and rules 4 and 5: pattern count and path closures --------------

/// What one walk over every pattern of a query finds, those inside `EXISTS`
/// included.
#[derive(Default)]
struct Survey {
    /// How many patterns and operators there are.
    patterns: usize,
    /// Whether a path closure repeats a sequence.
    closed_sequence: bool,
    /// Whether there is a `SERVICE`.
    service: bool,
}

impl Survey {
    fn of(pattern: &GraphPattern) -> Self {
        let mut survey = Self::default();
        survey.visit(pattern);
        survey
    }

    fn visit(&mut self, pattern: &GraphPattern) {
        match pattern {
            GraphPattern::Bgp { patterns: triples } => self.patterns += triples.len(),
            GraphPattern::Path { path, .. } => {
                self.patterns += 1;
                self.closed_sequence |= repeats_a_sequence(path, false);
            }
            GraphPattern::Service { .. } => {
                self.patterns += 1;
                self.service = true;
            }
            _ => self.patterns += 1,
        }
        let (inner, expressions) = parts(pattern);
        let mut held = Vec::new();
        for e in expressions {
            exists_patterns(e, &mut held);
        }
        for p in inner.into_iter().chain(held) {
            self.visit(p);
        }
    }
}

fn repeats_a_sequence(path: &PropertyPathExpression, repeated: bool) -> bool {
    match path {
        PropertyPathExpression::NamedNode(_) | PropertyPathExpression::NegatedPropertySet(_) => {
            false
        }
        PropertyPathExpression::Sequence(a, b) => {
            repeated || repeats_a_sequence(a, false) || repeats_a_sequence(b, false)
        }
        PropertyPathExpression::Alternative(a, b) => {
            repeats_a_sequence(a, repeated) || repeats_a_sequence(b, repeated)
        }
        PropertyPathExpression::Reverse(a) | PropertyPathExpression::ZeroOrOne(a) => {
            repeats_a_sequence(a, repeated)
        }
        PropertyPathExpression::ZeroOrMore(a) | PropertyPathExpression::OneOrMore(a) => {
            repeats_a_sequence(a, true)
        }
    }
}

// -- rule 2: rows made without the store --------------------------------------

/// The product of every store-free row source in the query (saturating).
fn free_rows(pattern: &GraphPattern) -> u64 {
    let mut product = 1;
    let rows = store_free(pattern, &mut product);
    fold_rows(&mut product, rows);
    product
}

fn fold_rows(product: &mut u64, rows: Option<u64>) {
    if let Some(rows) = rows {
        *product = product.saturating_mul(rows.max(1));
    }
}

/// `Some(n)` when the pattern never reads the store and yields at most `n`
/// rows; `None` when it reads the store. A store-free part joined to a part
/// that reads is folded into `product`, as is one inside an `EXISTS`.
fn store_free(pattern: &GraphPattern, product: &mut u64) -> Option<u64> {
    let mut held = Vec::new();
    for e in parts(pattern).1 {
        exists_patterns(e, &mut held);
    }
    for inner in held {
        let rows = store_free(inner, product);
        fold_rows(product, rows);
    }
    match pattern {
        GraphPattern::Bgp { patterns } => patterns.is_empty().then_some(1),
        GraphPattern::Path { .. } => None,
        GraphPattern::Values { bindings, .. } => Some(bindings.len() as u64),
        GraphPattern::Join { left, right }
        | GraphPattern::Lateral { left, right }
        | GraphPattern::LeftJoin { left, right, .. } => {
            let (l, r) = (store_free(left, product), store_free(right, product));
            match (l, r) {
                // An OPTIONAL keeps a left row that found no match.
                (Some(l), Some(r)) => Some(l.saturating_mul(r.max(1))),
                (l, r) => {
                    fold_rows(product, l);
                    fold_rows(product, r);
                    None
                }
            }
        }
        GraphPattern::Union { left, right } => {
            let (l, r) = (store_free(left, product), store_free(right, product));
            match (l, r) {
                (Some(l), Some(r)) => Some(l.saturating_add(r)),
                (l, r) => {
                    fold_rows(product, l);
                    fold_rows(product, r);
                    None
                }
            }
        }
        GraphPattern::Minus { left, right } => {
            let (l, r) = (store_free(left, product), store_free(right, product));
            fold_rows(product, r);
            l
        }
        GraphPattern::Filter { inner, .. }
        | GraphPattern::Extend { inner, .. }
        | GraphPattern::OrderBy { inner, .. }
        | GraphPattern::Group { inner, .. }
        | GraphPattern::Graph { inner, .. }
        | GraphPattern::Service { inner, .. }
        | GraphPattern::Distinct { inner }
        | GraphPattern::Reduced { inner }
        | GraphPattern::Slice { inner, .. }
        | GraphPattern::Project { inner, .. } => store_free(inner, product),
    }
}

// -- rule 3: computed value size ----------------------------------------------

/// Upper bounds, in bytes, on the values a query computes and on what its
/// function calls read. Sizes are tracked per variable name across the whole
/// query, which errs towards refusing when two subqueries reuse a name.
#[derive(Default)]
struct Growth {
    sizes: BTreeMap<String, u64>,
    base: u64,
    /// Variables that hold the result of a `GROUP_CONCAT`, whose size follows
    /// the data and has no bound.
    unbounded: BTreeSet<String>,
    changed: bool,
    // What the last pass found.
    peak: u64,
    bound: u64,
    work: u64,
    binds_a_computed_value: bool,
    reuses_an_unbounded_value: bool,
}

impl Growth {
    /// Size every expression, or `None` when the sizes do not settle within
    /// [`GROWTH_PASSES`]. Sizes only rise from one pass to the next.
    fn settle(mut self, pattern: &GraphPattern) -> Option<Self> {
        for _ in 0..GROWTH_PASSES {
            self.changed = false;
            (self.peak, self.bound, self.work) = (0, 0, 0);
            self.pattern(pattern);
            if !self.changed || self.peak > MAX_VALUE_BYTES {
                return Some(self);
            }
        }
        None
    }

    /// Rules 3, 6 and 7 over what was found. `product` says the query
    /// multiplies two groups.
    fn verdict(&self, product: bool) -> Result<(), LoomError> {
        let refuse = |why: String| Err(LoomError::BadQuery(why));
        if self.peak > MAX_VALUE_BYTES {
            return refuse(format!(
                "an expression could build a value of {} bytes; at most {MAX_VALUE_BYTES} \
                 are served. Avoid feeding a computed string back into CONCAT or REPLACE",
                self.peak
            ));
        }
        if self.reuses_an_unbounded_value {
            return refuse(
                "the result of a GROUP_CONCAT is used in an expression; its size has no \
                 bound, so it may only be selected as it is"
                    .to_owned(),
            );
        }
        if self.bound > MAX_BOUND_BYTES {
            return refuse(format!(
                "a BIND or SELECT expression could build a value of {} bytes; at most \
                 {MAX_BOUND_BYTES} are served, since each one is kept until the query ends",
                self.bound
            ));
        }
        if product && self.binds_a_computed_value {
            return refuse(
                "the query multiplies two groups of patterns and builds a value for each \
                 row with a BIND or SELECT expression; every such value is kept until the \
                 query ends. Link the groups with a shared variable, or select the \
                 variables as they are"
                    .to_owned(),
            );
        }
        let most = if product {
            MAX_PRODUCT_ROW_WORK
        } else {
            MAX_ROW_WORK
        };
        if self.work > most {
            return refuse(format!(
                "the function calls in the query could read {} bytes for one row; at most \
                 {most} are served ({MAX_PRODUCT_ROW_WORK} when the query multiplies two \
                 groups). Use fewer calls, or shorter literals",
                self.work
            ));
        }
        Ok(())
    }

    fn raise(&mut self, variable: &str, size: u64) {
        let known = self.sizes.entry(variable.to_owned()).or_insert(0);
        if size > *known {
            *known = size;
            self.changed = true;
        }
    }

    fn mark_unbounded(&mut self, variable: &str) {
        self.changed |= self.unbounded.insert(variable.to_owned());
    }

    fn pattern(&mut self, pattern: &GraphPattern) {
        match pattern {
            GraphPattern::Extend {
                inner,
                variable,
                expression,
            } => {
                self.pattern(inner);
                let size = match expression {
                    // A rename: nothing new is built, and an unbounded value
                    // stays one under its new name.
                    Expression::Variable(from) => {
                        if self.unbounded.contains(from.as_str()) {
                            self.mark_unbounded(variable.as_str());
                        }
                        self.variable(from.as_str())
                    }
                    // A constant is one value however many rows carry it.
                    Expression::NamedNode(_) | Expression::Literal(_) => self.size(expression),
                    computed => {
                        let size = self.size(computed);
                        self.bound = self.bound.max(size);
                        // Arithmetic, comparisons and logic give a number or
                        // a boolean, which are not kept.
                        self.binds_a_computed_value |= matches!(
                            computed,
                            Expression::FunctionCall(..)
                                | Expression::If(..)
                                | Expression::Coalesce(_)
                        );
                        size
                    }
                };
                self.raise(variable.as_str(), size);
            }
            GraphPattern::Group {
                inner, aggregates, ..
            } => {
                self.pattern(inner);
                for (variable, aggregate) in aggregates {
                    let size = self.aggregate(aggregate);
                    self.raise(variable.as_str(), size);
                    if let AggregateExpression::FunctionCall {
                        name: AggregateFunction::GroupConcat { .. } | AggregateFunction::Custom(_),
                        ..
                    } = aggregate
                    {
                        self.mark_unbounded(variable.as_str());
                    }
                }
            }
            other => {
                let (patterns, expressions) = parts(other);
                for p in patterns {
                    self.pattern(p);
                }
                for e in expressions {
                    self.size(e);
                }
            }
        }
    }

    /// The size bound of a variable: what was computed for it, and never less
    /// than a stored value, since a pattern may bind the same name.
    fn variable(&self, name: &str) -> u64 {
        self.sizes
            .get(name)
            .copied()
            .unwrap_or(0)
            .max(STORED_VALUE_BYTES)
    }

    fn aggregate(&mut self, aggregate: &AggregateExpression) -> u64 {
        match aggregate {
            AggregateExpression::CountSolutions { .. } => SMALL_VALUE_BYTES,
            AggregateExpression::FunctionCall { name, expr, .. } => {
                let size = self.size(expr);
                match name {
                    AggregateFunction::Count | AggregateFunction::Sum | AggregateFunction::Avg => {
                        SMALL_VALUE_BYTES
                    }
                    AggregateFunction::Min | AggregateFunction::Max | AggregateFunction::Sample => {
                        size
                    }
                    AggregateFunction::GroupConcat { separator } => size
                        .saturating_add(separator.as_ref().map_or(1, |s| s.len() as u64))
                        .saturating_mul(GROUP_CONCAT_ROWS),
                    AggregateFunction::Custom(_) => size.saturating_mul(GROUP_CONCAT_ROWS),
                }
            }
        }
    }

    /// An upper bound on the size of the expression's value. Every
    /// sub-expression is sized on the way, since each is built in full even
    /// when only its length or a comparison survives.
    fn size(&mut self, expression: &Expression) -> u64 {
        let size = match expression {
            Expression::NamedNode(n) => n.as_str().len() as u64,
            Expression::Literal(l) => l.value().len() as u64,
            Expression::Variable(v) => {
                self.reuses_an_unbounded_value |= self.unbounded.contains(v.as_str());
                self.variable(v.as_str())
            }
            Expression::Bound(_) => SMALL_VALUE_BYTES,
            Expression::Exists(pattern) => {
                self.pattern(pattern);
                SMALL_VALUE_BYTES
            }
            Expression::UnaryPlus(a) | Expression::UnaryMinus(a) | Expression::Not(a) => {
                self.size(a);
                SMALL_VALUE_BYTES
            }
            Expression::Or(a, b)
            | Expression::And(a, b)
            | Expression::Equal(a, b)
            | Expression::SameTerm(a, b)
            | Expression::Greater(a, b)
            | Expression::GreaterOrEqual(a, b)
            | Expression::Less(a, b)
            | Expression::LessOrEqual(a, b)
            | Expression::Add(a, b)
            | Expression::Subtract(a, b)
            | Expression::Multiply(a, b)
            | Expression::Divide(a, b) => {
                self.size(a);
                self.size(b);
                SMALL_VALUE_BYTES
            }
            Expression::In(a, rest) => {
                self.size(a);
                for e in rest {
                    self.size(e);
                }
                SMALL_VALUE_BYTES
            }
            Expression::If(a, b, c) => {
                self.size(a);
                let (then, otherwise) = (self.size(b), self.size(c));
                then.max(otherwise)
            }
            Expression::Coalesce(all) => {
                let mut largest = SMALL_VALUE_BYTES;
                for e in all {
                    largest = largest.max(self.size(e));
                }
                largest
            }
            Expression::FunctionCall(function, arguments) => {
                let mut sizes = Vec::with_capacity(arguments.len());
                for e in arguments {
                    sizes.push(self.size(e));
                }
                let total = sizes.iter().fold(0_u64, |a, b| a.saturating_add(*b));
                self.work = self.work.saturating_add(total);
                match function {
                    Function::Replace => replaced(&sizes, arguments),
                    // One character can become three (percent-encoding, and
                    // case mappings such as U+0390).
                    Function::EncodeForUri | Function::UCase | Function::LCase => {
                        total.saturating_mul(3)
                    }
                    Function::Iri => total.saturating_add(self.base),
                    // CONCAT is the sum of its arguments; every other function
                    // returns no more than it was given, or something small.
                    _ => total.saturating_add(SMALL_VALUE_BYTES),
                }
            }
        };
        self.peak = self.peak.max(size);
        size
    }
}

/// An upper bound on the size of a `REPLACE` result, given the size bounds
/// of its arguments.
///
/// In general every match may be replaced and an empty match is one between
/// each pair of characters, so the result can be the input times one more
/// than the replacement. When the pattern and the replacement are literals,
/// no flags are given and the pattern cannot match the empty string, matches
/// do not overlap and each uses up input: `n` bytes of input hold at most
/// `n / shortest match` of them, and a `$group` in the replacement can copy
/// no more than the match it came from.
fn replaced(sizes: &[u64], arguments: &[Expression]) -> u64 {
    let input = sizes.first().copied().unwrap_or(0);
    let general = input.saturating_mul(sizes.get(2).copied().unwrap_or(0).saturating_add(1));
    let [_, Expression::Literal(pattern), Expression::Literal(replacement)] = arguments else {
        return general;
    };
    // The evaluator hands the pattern to the same regex syntax.
    let Ok(parsed) = regex_syntax::parse(pattern.value()) else {
        return general;
    };
    let shortest = match parsed.properties().minimum_len() {
        Some(n) if n > 0 => n as u64,
        _ => return general,
    };
    let replacement = replacement.value();
    let copies = replacement.matches('$').count() as u64;
    let fixed = replacement.len() as u64 - copies;
    let matches = input / shortest;
    if copies == 0 {
        input.saturating_add(matches.saturating_mul(fixed.saturating_sub(shortest)))
    } else {
        input
            .saturating_mul(copies)
            .saturating_add(matches.saturating_mul(fixed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PREFIX: &str = "PREFIX ex: <http://example.org/> ";

    fn width(q: &str) -> usize {
        cross_width(&format!("{PREFIX}{q}")).expect("parses")
    }

    fn refused(q: &str, because: &str) {
        let err = check(&format!("{PREFIX}{q}")).expect_err(q);
        assert!(
            matches!(&err, LoomError::BadQuery(m) if m.contains(because)),
            "expected a refusal mentioning {because:?}, got {err:?} for: {q}"
        );
    }

    fn served(q: &str) {
        check(&format!("{PREFIX}{q}")).unwrap_or_else(|e| panic!("refused {q}: {e}"));
    }

    /// Whether the parser reads a `SERVICE` in `query`, found in the printed
    /// algebra, which has one spelling for it, independently of the guard's walk.
    fn parses_to_a_service(query: &str) -> bool {
        let parsed = parse(query).unwrap_or_else(|e| panic!("{query}: {e}"));
        parsed.to_sse().contains("(service ")
    }

    #[test]
    fn service_is_refused_in_every_spelling_the_parser_accepts() {
        let prologue = "PREFIX : <http://e.org/> PREFIX x: <http://x.org/> \
                        PREFIX ex: <http://example.org/> ";
        let group = "{ ?s ?p ?o }";
        for call in [
            // A prefixed address straight after the keyword reads as a prefix
            // label to a scan for words: this is the spelling that got through.
            format!("SERVICE:x {group}"),
            format!("SERVICE: {group}"),
            format!("SERVICE :x {group}"),
            format!("SERVICE x:sparql {group}"),
            format!("SERVICE<http://x.org/sparql>{group}"),
            format!("service <http://x.org/sparql> {group}"),
            format!("SeRvIcE\t\n:x{group}"),
            format!("SERVICE#comment\n:x {group}"),
            format!("SERVICE # {{ \n <http://x.org/#a> {group}"),
            format!("SERVICE SILENT :x {group}"),
            format!("SERVICE SILENT:x {group}"),
            format!("SERVICE silent#c\n<http://x.org/> {group}"),
            format!("SERVICE ?endpoint {group}"),
            format!("SERVICE $endpoint {group}"),
            "SERVICE:x {}".to_owned(),
        ] {
            for query in [
                format!("SELECT * {{ {call} }}"),
                format!("ASK {{ ?a ex:p ?b . {call} }}"),
                format!("CONSTRUCT {{ ?s ?p ?o }} WHERE {{ {call} }}"),
                format!("DESCRIBE ?s {{ {call} }}"),
                format!("SELECT * {{ ?s ex:p ?b OPTIONAL {{ {call} }} }}"),
                format!("SELECT * {{ {{ SELECT * {{ {call} }} LIMIT 1 }} }}"),
                format!("SELECT * {{ {{ ?s ex:p ?o }} UNION {{ {call} }} }}"),
                format!("SELECT * {{ ?s ex:p ?o MINUS {{ {call} }} }}"),
                format!("SELECT * {{ GRAPH ?g {{ {call} }} }}"),
                format!("SELECT * {{ ?s ex:p ?o FILTER EXISTS {{ {call} }} }}"),
                format!("SELECT * {{ ?s ex:p ?o FILTER(1 < 2 && NOT EXISTS {{ {call} }}) }}"),
                format!("SELECT * {{ ?s ex:p ?o BIND(EXISTS {{ {call} }} AS ?e) }}"),
                format!("SELECT ?s {{ ?s ex:p ?o }} ORDER BY EXISTS {{ {call} }}"),
                format!("SELECT (COUNT(EXISTS {{ {call} }}) AS ?n) {{ ?s ex:p ?o }}"),
                format!("SELECT * {{ SERVICE :outer {{ {call} }} }}"),
            ] {
                let query = format!("{prologue}{query}");
                assert!(parses_to_a_service(&query), "no SERVICE in: {query}");
                let err = check(&query).expect_err(&query);
                assert!(
                    matches!(&err, LoomError::BadQuery(m) if m.contains("SERVICE")),
                    "refused for something else ({err:?}): {query}"
                );
            }
        }
    }

    #[test]
    fn a_name_spelt_like_service_is_served() {
        for query in [
            "PREFIX SERVICE: <http://e.org/> SELECT * { ?s SERVICE:x ?o }",
            "PREFIX c: <http://e.org/> SELECT ?service { ?service a c:Service }",
            "SELECT * { ?s <http://e.org/SERVICE:x> \"SERVICE:x {}\" } # SERVICE:x {}",
        ] {
            assert!(!parses_to_a_service(query), "{query}");
            check(query).unwrap_or_else(|e| panic!("refused {query}: {e}"));
        }
    }

    #[test]
    fn connected_patterns_are_one_group() {
        assert_eq!(
            width("SELECT * { ?a ex:p ?b . ?b ex:q ?c . ?c ex:r ?d }"),
            1
        );
        assert_eq!(width("SELECT * { ?a ?p ?b }"), 1);
        // Linked through a blank node, and through a property path.
        assert_eq!(width("SELECT * { ?a ex:p _:x . _:x ex:q ?c }"), 1);
        assert_eq!(width("SELECT * { ?a ex:p* ?b . ?b ex:q ?c }"), 1);
    }

    #[test]
    fn a_pattern_without_variables_is_no_group() {
        assert_eq!(width("ASK { ex:a ex:p ex:b . ex:c ex:p ex:d }"), 0);
        assert_eq!(width("SELECT * { ex:a ex:p ex:b . ?s ex:p ?o }"), 1);
    }

    #[test]
    fn unrelated_groups_add() {
        assert_eq!(width("SELECT * { ?a ex:p ?b . ?c ex:p ?d }"), 2);
        assert_eq!(
            width("SELECT * { ?a ex:p ?b . ?c ex:p ?d . ?e ex:p ?f }"),
            3
        );
        // The order the patterns are written in does not matter: the last one
        // links the first two.
        assert_eq!(
            width("SELECT * { ?a ex:p ?b . ?c ex:p ?d . ?b ex:q ?c }"),
            1
        );
    }

    #[test]
    fn a_filter_does_not_link_groups() {
        assert_eq!(
            width("SELECT * { ?a ex:p ?b . ?c ex:p ?d . ?e ex:p ?f FILTER(?a != ?c && ?c != ?e) }"),
            3
        );
    }

    #[test]
    fn subqueries_optional_and_union_are_followed() {
        // A subquery hides its variables but not its cost.
        assert_eq!(
            width(
                "SELECT * { { SELECT ?a (COUNT(*) AS ?n) { ?a ?b ?c . ?d ?e ?f } GROUP BY ?a } \
                 ?g ex:p ?h }"
            ),
            3
        );
        // Joined on what it projects, it is one group as wide as its inside.
        assert_eq!(
            width("SELECT * { { SELECT ?a { ?a ?b ?c . ?d ?e ?f } } ?a ex:p ?h }"),
            2
        );
        assert_eq!(
            width("SELECT * { ?a ex:p ?b OPTIONAL { ?c ex:p ?d . ?e ex:p ?f } }"),
            3
        );
        assert_eq!(width("SELECT * { ?a ex:p ?b OPTIONAL { ?a ex:q ?d } }"), 1);
        assert_eq!(
            width("SELECT * { { ?a ex:p ?b } UNION { ?c ex:p ?d . ?e ex:p ?f } }"),
            2
        );
        assert_eq!(
            width("SELECT * { ?a ex:p ?b . ?c ex:p ?d } ORDER BY ?a LIMIT 5"),
            2
        );
        assert_eq!(
            width("SELECT * { ?a ex:p ?b LATERAL { ?c ex:p ?d . ?e ex:p ?f } }"),
            3
        );
        assert_eq!(width("SELECT * { ?a ex:p ?b LATERAL { ?a ex:q ?d } }"), 1);
    }

    #[test]
    fn a_link_fuses_one_factor_and_the_rest_still_multiply() {
        // Each subquery is two factors; ?a joins one from each, leaving three.
        assert_eq!(
            width(
                "SELECT * { { SELECT ?a { ?a ex:p ?b . ?d ex:p ?e } } \
                 { SELECT ?a { ?a ex:q ?c . ?g ex:p ?h } } }"
            ),
            3
        );
        assert_eq!(
            width(
                "SELECT * { { SELECT ?a { ?a ex:p ?b . ?d ex:p ?e } } \
                 OPTIONAL { SELECT ?a { ?a ex:q ?c . ?g ex:p ?h } } }"
            ),
            3
        );
    }

    #[test]
    fn a_variable_that_may_be_unbound_links_nothing() {
        let three = "?a ex:l ?x . ?c ex:l ?y . ?e ex:l ?z";
        for q in [
            // UNDEF in VALUES.
            format!("SELECT * {{ VALUES (?a ?c ?e) {{ (UNDEF UNDEF UNDEF) }} {three} }}"),
            // Bound only inside an OPTIONAL.
            format!("SELECT * {{ OPTIONAL {{ ?a ex:none ?c . ?c ex:none ?e }} {three} }}"),
            // Bound by a BIND, which may fail.
            "SELECT * { { ?a ex:l ?x BIND(?u AS ?k) } { ?c ex:l ?y BIND(?u AS ?k) } \
             { ?e ex:l ?z BIND(?u AS ?k) } }"
                .to_owned(),
            // Projected by a subquery that never binds it.
            "SELECT * { { SELECT ?k { ?a ex:l ?x } } { SELECT ?k { ?c ex:l ?y } } \
             { SELECT ?k { ?e ex:l ?z } } }"
                .to_owned(),
            // Bound in one UNION branch only.
            format!("SELECT * {{ {{ ?a ex:p ?c . ?c ex:p ?e }} UNION {{ ?q ex:p ?r }} {three} }}"),
        ] {
            assert!(width(&q) >= 3, "scored {} for: {q}", width(&q));
        }
        // A VALUES row that binds its variable does link.
        assert_eq!(
            width("SELECT * { VALUES ?a { ex:x ex:y } ?a ex:l ?x . ?a ex:m ?y }"),
            1
        );
    }

    #[test]
    fn rows_count_whether_or_not_they_carry_a_variable() {
        // Two rows with no variable still double whatever they are joined to.
        assert_eq!(width("SELECT * { VALUES () { () () } }"), 1);
        assert_eq!(width("SELECT * { { } UNION { } }"), 1);
        assert_eq!(width("SELECT * { VALUES ?x { 1 } }"), 0);
        assert_eq!(
            width("SELECT * { VALUES ?x { 1 2 } VALUES ?y { 1 2 } VALUES ?z { 1 2 } }"),
            3
        );
        assert_eq!(
            width("SELECT * { { {} UNION {} } { {} UNION {} } { {} UNION {} } }"),
            3
        );
    }

    #[test]
    fn exists_patterns_are_scored_wherever_the_expression_sits() {
        let wide = "{ ?d ?e ?f . ?g ?h ?i . ?j ?k ?l }";
        for q in [
            format!("SELECT * {{ ?a ?b ?c FILTER EXISTS {wide} }}"),
            format!("SELECT * {{ ?a ?b ?c FILTER NOT EXISTS {wide} }}"),
            format!("SELECT * {{ ?a ?b ?c FILTER(?a = ?b || (1 + IF(EXISTS {wide}, 1, 2)) > 1) }}"),
            format!("SELECT * {{ ?a ?b ?c BIND(EXISTS {wide} AS ?x) }}"),
            format!("SELECT (EXISTS {wide} AS ?x) {{ ?a ?b ?c }}"),
            format!("SELECT * {{ ?a ?b ?c }} ORDER BY (EXISTS {wide})"),
            format!("SELECT * {{ ?a ?b ?c OPTIONAL {{ ?a ex:p ?z FILTER EXISTS {wide} }} }}"),
            format!("SELECT (SUM(IF(EXISTS {wide}, 1, 0)) AS ?n) {{ ?a ?b ?c }}"),
            format!("SELECT ?a {{ ?a ?b ?c }} GROUP BY ?a HAVING (EXISTS {wide})"),
            format!("ASK {{ FILTER EXISTS {wide} }}"),
            // Nested: the wide pattern sits in an EXISTS inside an EXISTS.
            format!("SELECT * {{ ?a ?b ?c FILTER EXISTS {{ ?a ex:p ?z FILTER EXISTS {wide} }} }}"),
        ] {
            assert!(width(&q) >= 3, "scored {} for: {q}", width(&q));
            refused(&q, "cross product");
        }
    }

    #[test]
    fn an_exists_is_scored_like_a_per_row_join() {
        // Linked to its host by a variable: the usual "has no such edge" test.
        assert_eq!(
            width("SELECT * { ?a ex:p ?b FILTER NOT EXISTS { ?a ex:q ?c } }"),
            1
        );
        // Unlinked, it multiplies with the host.
        assert_eq!(
            width("SELECT * { ?a ex:p ?b FILTER EXISTS { ?c ex:q ?d } }"),
            2
        );
        // Two EXISTS on one host do not multiply with each other.
        assert_eq!(
            width("SELECT * { ?a ex:p ?b FILTER(EXISTS { ?c ex:q ?d } || EXISTS { ?e ex:q ?f }) }"),
            2
        );
    }

    #[test]
    fn three_groups_are_refused_and_two_are_served() {
        refused(
            "SELECT * { ?a ?b ?c . ?d ?e ?f . ?g ?h ?i }",
            "cross product",
        );
        served("SELECT * { ?a ?b ?c . ?d ?e ?f }");
    }

    #[test]
    fn a_property_path_is_never_multiplied() {
        // Alone, linked to a pattern, or linked to another path: served.
        served("SELECT * { ?a ex:p+ ?b }");
        served("SELECT * { ?a ex:p* ?b . ?b ex:q ?c }");
        served("SELECT * { ?a ex:p* ?b . ?b (ex:q|^ex:r)+ ?c }");
        served("SELECT * { ?a ex:p ?b FILTER NOT EXISTS { ?a ex:q+ ?c } }");
        // Unlinked to anything that yields rows: refused, even as a pair.
        refused("SELECT * { ?a ex:p+ ?b . ?c ex:q ?d }", "property path");
        refused("SELECT * { ?a ex:p+ ?b . ?c ex:q* ?d }", "property path");
        refused(
            "SELECT * { ?a ex:p ?b OPTIONAL { ?c ex:q+ ?d } }",
            "property path",
        );
        refused(
            "SELECT * { ?a ex:p ?b FILTER EXISTS { ?c ex:q+ ?d } }",
            "property path",
        );
        refused(
            "SELECT * { { SELECT ?a { ?a ex:p+ ?b } } { SELECT ?c { ?c ex:q ?d } } }",
            "property path",
        );
        // A path between two constants is at most one row and multiplies nothing.
        served("SELECT * { ex:a ex:p+ ex:b . ?c ex:q ?d }");
    }

    #[test]
    fn a_sequence_inside_a_path_closure_is_refused() {
        for q in [
            "SELECT * { ?a (ex:p/^ex:p)+ ?b }",
            "SELECT * { ?a (ex:p/ex:q)* ?b }",
            "SELECT * { ?a (ex:r|(ex:p/ex:q))+ ?b }",
            "SELECT * { ?a ^((ex:p/ex:q)?)* ?b }",
            "SELECT * { ?a ex:r ?b FILTER EXISTS { ?b (ex:p/ex:q)+ ?c } }",
        ] {
            refused(q, "repeats a sequence");
        }
        served("SELECT * { ?a (ex:p|^ex:q)+ ?b }");
        served("SELECT * { ?a ex:p+/ex:q* ?b }");
        served("SELECT * { ?a (!(ex:p|ex:q))* ?b }");
    }

    #[test]
    fn the_number_of_patterns_is_capped() {
        let triples = |n: usize| -> String {
            let each: Vec<String> = (0..n).map(|i| format!("?s ex:p{i} ?o{i} .")).collect();
            each.join(" ")
        };
        // The query form and its solution modifiers are operators too.
        served(&format!("ASK {{ {} }}", triples(MAX_PATTERNS - 4)));
        refused(
            &format!("ASK {{ {} }}", triples(MAX_PATTERNS + 1)),
            "patterns",
        );
        // Operators count, and so do patterns inside an EXISTS.
        refused(
            &format!(
                "ASK {{ ?s ex:p ?o {} }}",
                "OPTIONAL { ?s ex:q ?x } ".repeat(40)
            ),
            "patterns",
        );
        refused(
            &format!(
                "ASK {{ ?s ex:p ?o FILTER EXISTS {{ {} }} }}",
                triples(MAX_PATTERNS)
            ),
            "patterns",
        );
        refused(
            &format!(
                "ASK {{ {}{{ ?s ex:p ?o }} }}",
                "{ ?s ex:p ?o } UNION ".repeat(40)
            ),
            "patterns",
        );
    }

    #[test]
    fn rows_made_without_the_store_are_capped() {
        let values = |var: &str, n: usize| {
            let rows: Vec<String> = (0..n).map(|i| i.to_string()).collect();
            format!("VALUES ?{var} {{ {} }}", rows.join(" "))
        };
        served(&format!("SELECT * {{ {} ?s ex:p ?x }}", values("x", 1_000)));
        served(&format!(
            "SELECT * {{ {} {} }}",
            values("x", 30),
            values("y", 30)
        ));
        refused(
            &format!("SELECT * {{ {} ?s ex:p ?x }}", values("x", 1_001)),
            "VALUES",
        );
        refused(
            &format!("SELECT * {{ {} {} }}", values("x", 40), values("y", 40)),
            "VALUES",
        );
        // Inside an EXISTS, a subquery or a MINUS they still count.
        refused(
            &format!(
                "SELECT * {{ ?s ex:p ?x FILTER EXISTS {{ {} }} }}",
                values("x", 1_001)
            ),
            "VALUES",
        );
        refused(
            &format!(
                "SELECT * {{ ?s ex:p ?x {{ SELECT ?x {{ {} }} }} }}",
                values("x", 1_001)
            ),
            "VALUES",
        );
        refused(
            &format!(
                "SELECT * {{ ?s ex:p ?x MINUS {{ {} }} }}",
                values("x", 1_001)
            ),
            "VALUES",
        );
        // Unions of empty groups are rows too: eight branches times 200.
        let branches = ["{}"; 8].join(" UNION ");
        refused(
            &format!("SELECT * {{ {{ {branches} }} {} }}", values("x", 200)),
            "VALUES",
        );
    }

    #[test]
    fn a_value_fed_back_into_itself_is_capped() {
        // Thirty-one doublings: 2 GiB from a kilobyte of query.
        let binds: Vec<String> = (1..=31)
            .map(|i| format!("BIND(CONCAT(?v{p}, ?v{p}) AS ?v{i})", p = i - 1))
            .collect();
        refused(
            &format!("SELECT ?v31 {{ BIND(\"x\" AS ?v0) {} }}", binds.join(" ")),
            "bytes",
        );
        // The same through nested subqueries.
        refused(
            "SELECT ?c { { SELECT (CONCAT(?b, ?b, ?b, ?b, ?b, ?b, ?b, ?b, ?b) AS ?c) \
             { { SELECT (CONCAT(?a, ?a, ?a, ?a, ?a, ?a, ?a, ?a, ?a) AS ?b) { ?s ex:p ?a } } } } }",
            "bytes",
        );
        // A nested REPLACE inside a FILTER, where only a length survives.
        let mut nested = "?l".to_owned();
        for _ in 0..12 {
            nested = format!("REPLACE({nested}, \"a\", \"aaaa\")");
        }
        refused(
            &format!("SELECT * {{ ?s ex:p ?l FILTER(STRLEN({nested}) > 1) }}"),
            "bytes",
        );
        // An aggregate over a computed value.
        refused(
            "SELECT (GROUP_CONCAT(?w) AS ?all) { ?s ex:p ?l \
             BIND(CONCAT(?l, ?l, ?l, ?l, ?l, ?l, ?l, ?l, ?l, ?l, ?l, ?l, ?l, ?l, ?l, ?l, ?l) AS ?w) }",
            "bytes",
        );
    }

    #[test]
    fn ordinary_string_work_is_served() {
        served("SELECT (CONCAT(STR(?s), \" - \", ?l) AS ?t) { ?s ex:label ?l }");
        served("SELECT * { ?s ex:label ?l BIND(REPLACE(LCASE(?l), \" \", \"_\") AS ?slug) }");
        served(
            "SELECT * { ?s ex:label ?l FILTER(CONTAINS(LCASE(STR(?l)), \"graph\")) } ORDER BY ?l",
        );
        served(
            "SELECT ?s (GROUP_CONCAT(DISTINCT ?l; separator=\", \") AS ?ls) (COUNT(*) AS ?n) \
             { ?s ex:label ?l } GROUP BY ?s",
        );
        served(
            "SELECT * { ?s ex:label ?l \
             BIND(IRI(CONCAT(\"http://example.org/\", ENCODE_FOR_URI(?l))) AS ?i) }",
        );
        // A short chain of derived values, each used once.
        served(
            "SELECT * { ?s ex:label ?l BIND(STR(?l) AS ?a) BIND(UCASE(?a) AS ?b) \
             BIND(CONCAT(?b, \"!\") AS ?c) }",
        );
    }

    #[test]
    fn a_single_row_multiplies_nothing() {
        // Three counts side by side are three rows, not a product.
        served(
            "SELECT * { { SELECT (COUNT(*) AS ?a) { ?s a ex:C } } \
             { SELECT (COUNT(*) AS ?b) { ?s ex:label ?l } } \
             { SELECT (COUNT(*) AS ?c) { ?s ex:sub ?o } } }",
        );
        // A count over a path beside another count, and beside a pattern.
        served(
            "SELECT * { { SELECT (COUNT(*) AS ?a) { ?s a ex:C } } \
             { SELECT (COUNT(*) AS ?b) { ?s ex:sub+ ex:top } } }",
        );
        served("SELECT * { ?x ex:label ?l { SELECT ?t { ?t ex:sub+ ex:top } LIMIT 1 } }");
        // What the single row is computed from is still scored.
        refused(
            "SELECT * { { SELECT (COUNT(*) AS ?n) { ?a ?b ?c . ?d ?e ?f . ?g ?h ?i } } }",
            "cross product",
        );
        refused(
            "SELECT * { ?x ex:label ?l \
             { SELECT ?t { ?t ex:sub+ ex:top . ?u ex:sub+ ex:top } LIMIT 1 } }",
            "cross product",
        );
        // Grouped, there is a row for each key.
        refused(
            "SELECT * { { SELECT ?s (COUNT(*) AS ?a) { ?s a ex:C } GROUP BY ?s } \
             { SELECT ?t (COUNT(*) AS ?b) { ?t ex:label ?l } GROUP BY ?t } \
             { SELECT ?u (COUNT(*) AS ?c) { ?u ex:sub ?o } GROUP BY ?u } }",
            "cross product",
        );
    }

    #[test]
    fn a_group_concat_may_only_be_selected() {
        served(
            "SELECT ?s (GROUP_CONCAT(?l; separator=\", \") AS ?all) \
             { ?s ex:label ?l } GROUP BY ?s",
        );
        // Its size follows the data: 8,000,000 labels made a 150 MB value,
        // and fifteen copies of that hashed ten times ran 73 s past its
        // cancellation at 4.8 GB.
        refused(
            "SELECT (STRLEN(?big) AS ?n) { { SELECT (GROUP_CONCAT(?a) AS ?g) \
             { SELECT ?a { ?x ex:label ?a . ?y ex:label ?b } LIMIT 8000000 } } \
             BIND(CONCAT(?g, ?g) AS ?big) }",
            "GROUP_CONCAT",
        );
        refused(
            "SELECT ?s { ?s ex:label ?l } GROUP BY ?s HAVING(STRLEN(GROUP_CONCAT(?l)) > 10)",
            "GROUP_CONCAT",
        );
    }

    #[test]
    fn the_work_done_for_one_row_is_capped() {
        let hashes = |n: usize, of: &str| {
            (0..n)
                .map(|_| format!("STRLEN(SHA512({of})) > 0"))
                .collect::<Vec<_>>()
                .join(" && ")
        };
        // A value under the size cap, hashed fifty times for every row.
        let k = "k".repeat(1_000);
        refused(
            &format!(
                "SELECT * {{ ?s ex:label ?l FILTER({}) }}",
                hashes(50, &format!("CONCAT(\"{k}\", \"{k}\", STR(?l))"))
            ),
            "for one row",
        );
        served(
            "SELECT * { ?s ex:label ?l \
             FILTER(STRLEN(SHA512(STR(?l))) > 0 && CONTAINS(LCASE(STR(?l)), \"a\")) }",
        );
        // Twelve calls over stored values are served on their own, and
        // refused over a product, where one read yields a row for every
        // collected one.
        let twelve = hashes(12, "?l");
        served(&format!("SELECT * {{ ?s ex:label ?l FILTER({twelve}) }}"));
        refused(
            &format!("SELECT * {{ ?s ex:label ?l . ?t ex:label ?m FILTER({twelve}) }}"),
            "for one row",
        );
        served("SELECT * { ?s ex:label ?l . ?t ex:label ?m FILTER(STR(?l) < STR(?m)) }");
    }

    #[test]
    fn a_value_kept_for_each_row_is_capped() {
        // Every distinct BIND value is kept until the query ends: 16,000 rows
        // of 56 KB were 894 MB.
        let k = "k".repeat(3_000);
        refused(
            &format!("SELECT * {{ ?s ?p ?o BIND(CONCAT(\"{k}\", \"{k}\", STR(?s)) AS ?w) }}"),
            "kept until the query ends",
        );
        refused(
            &format!("SELECT (CONCAT(\"{k}\", \"{k}\", STR(?s)) AS ?w) {{ ?s ?p ?o }}"),
            "kept until the query ends",
        );
        // The same string in a FILTER is built and dropped.
        served(&format!(
            "SELECT * {{ ?s ?p ?o FILTER(STRLEN(CONCAT(\"{k}\", \"{k}\", STR(?s))) > 0) }}"
        ));
        // A constant is one value, and a rename is none.
        served(&format!(
            "SELECT * {{ ?s ?p ?o BIND(\"{k}{k}\" AS ?w) BIND(?w AS ?v) }}"
        ));
        served("SELECT * { ?s ex:label ?l BIND(CONCAT(STR(?s), \" / \", STR(?l)) AS ?w) }");
    }

    #[test]
    fn a_product_keeps_no_computed_value() {
        // 40 bytes a row over a two-way product was 0.74 GB in 5 s.
        refused(
            "SELECT * { ?x ex:label ?a . ?y ex:label ?b BIND(CONCAT(STR(?a), STR(?b)) AS ?w) }",
            "multiplies two groups",
        );
        refused(
            "SELECT (SHA1(STR(?a)) AS ?h) { ?x ex:label ?a . ?y ex:label ?b }",
            "multiplies two groups",
        );
        // Numbers and booleans are not kept; nor are a count or a rename.
        served("SELECT (?a < ?b AS ?before) { ?x ex:label ?a . ?y ex:label ?b }");
        served("SELECT (COUNT(*) AS ?n) { ?x ex:label ?a . ?y ex:label ?b }");
        served("SELECT (?a AS ?first) ?b { ?x ex:label ?a . ?y ex:label ?b }");
    }

    #[test]
    fn a_replace_is_sized_from_its_pattern() {
        // Six clean-up steps on a local name: each pattern uses up at least a
        // character, so nothing here can grow much.
        served(
            "SELECT ?n { ?c a ex:C BIND(REPLACE(REPLACE(REPLACE(REPLACE(REPLACE(REPLACE(\
             STR(?c), \"^.*[/#]\", \"\"), \"_\", \" \"), \"-\", \" \"), \"%20\", \" \"), \
             \"([a-z])([A-Z])\", \"$1 $2\"), \"  \", \" \") AS ?n) }",
        );
        // A pattern that can match nothing matches between every character.
        refused(
            "SELECT * { ?s ex:label ?l FILTER(STRLEN(REPLACE(REPLACE(\
             ?l, \"a*\", \"bbbbbbbb\"), \"a*\", \"bbbbbbbb\")) > 0) }",
            "could build a value",
        );
        // Flags can change what a pattern matches, so they get the general bound.
        refused(
            "SELECT * { ?s ex:label ?l FILTER(STRLEN(REPLACE(REPLACE(\
             ?l, \" \", \"bbbbbbbb\", \"x\"), \" \", \"bbbbbbbb\", \"x\")) > 0) }",
            "could build a value",
        );
        // A `$group` can copy its match, however long the match is.
        refused(
            "SELECT * { ?s ex:label ?l FILTER(STRLEN(REPLACE(REPLACE(REPLACE(\
             ?l, \"(.+)\", \"$1$1$1$1$1$1$1$1\"), \"(.+)\", \"$1$1$1$1$1$1$1$1\"), \
             \"(.+)\", \"$1$1$1$1$1$1$1$1\")) > 0) }",
            "could build a value",
        );
    }

    #[test]
    fn a_query_that_does_not_parse_is_a_bad_query() {
        assert!(matches!(
            check("SELECT WHERE {").unwrap_err(),
            LoomError::BadQuery(_)
        ));
    }
}
