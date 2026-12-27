//! ontomark's adversarial fixture bundle, served by the Loom (VisionFlow audit,
//! 20 December 2026, census item 9; ADR-141, ADR-142).
//!
//! `tests/fixtures/ontomark-adversarial/` is ontomark's
//! `conformance/adversarial/`, vendored by hash: [`MANIFEST_SHA256`] pins its
//! `SHA256SUMS`, which lists every other file. It is the copy in ontomark's tag
//! v0.17.2 (bundle contract 4). To re-vendor, copy the directory from a newer ontomark, check it with
//! `sha256sum --check --strict SHA256SUMS`, and update the pin.
//!
//! The test builds the corpus the way the nightly does (`--vault all`, public
//! scope) with the ontomark the Loom pins: the workspace `ontomark-compile`
//! and the estate profile of the same release. It activates the bundle's
//! `data/` directory through the same `LoadedBundle` activation the service
//! uses, and then asks every read path of the real router — `/health`, the
//! generation routes, scaffold, label search, SPARQL and each MCP tool — for
//! the fixture's public and private names. It requires that:
//!
//! * the served classes are exactly the contract's public classes;
//! * no response carries a private page's IRI or any of its own content;
//! * a private page's name or slug is served only inside a sentence the contract
//!   lists as published as written, or a public page's title;
//! * without the owner's permission for a name the pinned ontomark refuses the
//!   build. (A local preview, which skips that refusal, is marked
//!   `"publishable": false`; the nightly never makes one, and nothing here holds
//!   that the Loom refuses one installed by hand.)
//! * `/health` reports the generation's ontology digest, and the served
//!   ontology's `owl:versionIRI` agreeing with it.
//!
//! `/health` says whether the private-name test runs for the pinned producer
//! (`producer.private_name_conformance_active`, `loom_facade::producer`); the
//! last test here holds that claim to this file. What to change at the next
//! ontomark release is in `docs/published-generation-reload.md` ("When ontomark
//! releases").

// Prose names ontomark, VisionFlow and file names verbatim.
#![allow(clippy::doc_markdown)]

mod common;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use common::{call, generation_with_id, sha256_hex, StubEmbed, StubVector};
use loom_backend_openai::OpenAiBackend;
use loom_facade::{build_router, AppState, Config, LoadedBundle};
use loom_graph_oxigraph::OxigraphStore;
use loom_scaffold::policy::InjectionPolicy;
use loom_scaffold::LexicalRetriever;
use serde_json::{json, Value};

/// sha256 of the vendored bundle's `SHA256SUMS`: the value `/health` reports
/// as `producer.adversarial_fixture_manifest_sha256`.
const MANIFEST_SHA256: &str = loom_facade::producer::VENDORED_ADVERSARIAL_MANIFEST_SHA256;

/// The served ontology's IRI under the estate profile; `owl:versionIRI` is
/// this plus the generation's `ontology_digest`.
const ONTOLOGY_IRI: &str = "https://narrativegoldmine.com/ontology";

fn bundle() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ontomark-adversarial")
}

fn contract() -> Value {
    serde_json::from_slice(&std::fs::read(bundle().join("expected/inclusion.json")).unwrap())
        .unwrap()
}

fn strings(v: &Value) -> BTreeSet<String> {
    v.as_array()
        .expect("array")
        .iter()
        .map(|s| s.as_str().expect("string").to_owned())
        .collect()
}

fn files(root: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let rel = path.strip_prefix(root).unwrap();
                let parts: Vec<_> = rel.iter().map(|p| p.to_string_lossy()).collect();
                out.push(parts.join("/"));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

fn copy_tree(from: &Path, to: &Path) {
    for rel in files(from) {
        let target = to.join(&rel);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::copy(from.join(&rel), target).unwrap();
    }
}

/// Every IRI of a page the contract says is not public.
fn private_identities() -> BTreeSet<String> {
    private_pages("iris")
}

/// The strings under `field` of every private page in the contract.
fn private_pages(field: &str) -> BTreeSet<String> {
    let found: BTreeSet<String> = contract()["private_pages"]
        .as_array()
        .expect("private_pages")
        .iter()
        .flat_map(|page| strings(&page[field]))
        .collect();
    assert!(!found.is_empty(), "the contract lists no {field}");
    found
}

/// A built generation of the fixture and the state serving it.
struct Served {
    _dir: tempfile::TempDir,
    data: PathBuf,
    state: AppState,
}

impl Served {
    fn router(&self) -> Router {
        build_router(self.state.clone())
    }
}

/// Build the vault at `repo` into `out` with the pinned ontomark, the way the
/// nightly does.
fn build_fixture(repo: &Path, out: &Path) -> anyhow::Result<()> {
    use ontomark_compile::build::{self, Scope};
    use ontomark_compile::input::vocabulary::Vocabulary;

    let build_contract = &contract()["build"];
    let options = build::Options {
        vault_root: repo.join("knowledge"),
        out: out.to_path_buf(),
        repo_root: repo.to_path_buf(),
        with_markdown_mirror: false,
        generated_at: Some(build_contract["generated_at"].as_str().unwrap().to_owned()),
        source: Some((
            build_contract["source_commit"].as_str().unwrap().to_owned(),
            false,
        )),
        stale_after: None,
        publish_out: None,
        with_working_publish: true,
        redact_private_links: None,
        private_names_local_preview: false,
        scope: Scope::Public,
        certificate_out: None,
    };
    let vocab = Vocabulary::load(repo.join("ontology/vocabulary.yaml")).unwrap();
    build::run(
        &options,
        &ontomark_profile_estate::profile(),
        &vocab,
        &ontomark_compile::whelk::WhelkEl,
    )?;
    Ok(())
}

/// Build the fixture with the pinned ontomark and serve its `data/`.
fn served() -> Served {
    served_after(|_| ())
}

/// [`served`], with `plant` applied to the built `data/` once its marker is
/// checked and before the graph and the index are read: a leak the build would
/// have had to make.
fn served_after(plant: impl FnOnce(&Path)) -> Served {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    copy_tree(&bundle().join("vault"), &repo);
    let out = dir.path().join("out");
    build_fixture(&repo, &out).expect("the pinned ontomark builds the fixture");

    let data = out.join("data");
    let index_path = data.join("scaffold-index.json");
    let config = Config {
        index_path: index_path.to_string_lossy().into_owned(),
        prose_path: data.join("prose-index.json").to_string_lossy().into_owned(),
        hnsw_artifact: data.join("absent.rvdb").to_string_lossy().into_owned(),
        ledger_path: dir
            .path()
            .join("ledger.jsonl")
            .to_string_lossy()
            .into_owned(),
        ..Config::default()
    };
    let bundle = LoadedBundle::activate_or_degraded(&config.index_path)
        .expect("the ontomark bundle activates");
    assert!(
        bundle.identity().atomicity_verified,
        "the ontomark marker attests the served directory"
    );
    plant(&data);
    let retriever = LexicalRetriever::load(Some(&config.index_path))
        .expect("scaffold index loads")
        .with_prose(loom_scaffold::prose::load_prose(Path::new(
            &config.prose_path,
        )));
    let retriever = Arc::new(retriever);
    let state = AppState::new(
        retriever.clone(),
        retriever,
        Arc::new(StubVector::new(false, generation_with_id("none"), vec![])),
        Arc::new(OxigraphStore::load(&data)),
        Arc::new(StubEmbed { fail: true }),
        Arc::new(OpenAiBackend::new("", Duration::from_secs(5), 1536)),
        Arc::new(bundle),
        InjectionPolicy::default(),
        config,
    );
    Served {
        _dir: dir,
        data,
        state,
    }
}

fn rpc_tool(id: u32, name: &str, arguments: &Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": { "name": name, "arguments": arguments } })
}

async fn mcp(served: &Served, tool: &str, arguments: &Value) -> Value {
    let (status, body) = call(
        served.router(),
        "POST",
        "/mcp",
        Some(rpc_tool(1, tool, arguments)),
    )
    .await;
    assert!(status.is_success(), "{tool}: {status} {body}");
    body
}

/// One answer from a read path, with the arguments it was asked with.
///
/// An answer may repeat the caller's own argument (`loom.browse` echoes its
/// query, `loom.resolve` the IRIs it was given): that is the caller's input,
/// not an export. So a JSON string equal to an argument is discounted before
/// scanning, and only that: a private name anywhere else in the answer, even
/// inside a longer string, still counts. `lookup` marks a request that asked
/// for private identities, whose answer must also say it found none.
struct Answer {
    route: String,
    body: Value,
    asked: Vec<String>,
    lookup: bool,
}

impl Answer {
    fn new(route: String, body: Value, asked: &[&str]) -> Self {
        Self {
            route,
            body,
            asked: asked.iter().map(|s| (*s).to_owned()).collect(),
            lookup: false,
        }
    }

    /// What is scanned: an MCP answer's `structuredContent` (its `content`
    /// text is the same result serialised again, echoes included), else the
    /// whole body; with every string equal to an argument discounted.
    fn scanned(&self) -> Value {
        fn discount(value: &Value, asked: &[String]) -> Value {
            match value {
                Value::String(s) if asked.iter().any(|a| a == s) => Value::Null,
                Value::Array(items) => {
                    Value::Array(items.iter().map(|v| discount(v, asked)).collect())
                }
                Value::Object(map) => Value::Object(
                    map.iter()
                        .map(|(k, v)| (k.clone(), discount(v, asked)))
                        .collect(),
                ),
                other => other.clone(),
            }
        }
        let structured = &self.body["result"]["structuredContent"];
        let body = if structured.is_null() {
            &self.body
        } else {
            structured
        };
        discount(body, &self.asked)
    }
}

fn scan(answers: &mut Vec<Answer>, route: String, body: Value) {
    answers.push(Answer::new(route, body, &[]));
}

/// Every read path, asked for every public and private name the fixture has.
#[allow(clippy::too_many_lines)] // one flat list of requests reads best
async fn every_read(served: &Served) -> Vec<Answer> {
    let mut names: Vec<String> = private_pages("names").into_iter().collect();
    names.extend(
        [
            "Public Anchor",
            "Carrier Synonym",
            "Successor Name",
            "Original Name",
            "Adversarial Root",
            "Prototype",
        ]
        .map(str::to_owned),
    );
    let private_iris: Vec<String> = private_identities().into_iter().collect();
    let mut answers = Vec::new();

    for path in ["/health", "/loom/generation", "/generation", "/v1/models"] {
        let (_, body) = call(served.router(), "GET", path, None).await;
        scan(&mut answers, path.to_owned(), body);
    }
    for name in names.iter().map(String::as_str) {
        for path in ["/loom/scaffold", "/scaffold"] {
            let (_, body) = call(
                served.router(),
                "POST",
                path,
                Some(json!({ "prompt": name, "prose": true, "hops": 3, "max_seeds": 10 })),
            )
            .await;
            scan(&mut answers, format!("{path} {name}"), body);
        }
        for path in ["/loom/search", "/search"] {
            let (_, body) = call(
                served.router(),
                "POST",
                path,
                Some(json!({ "q": name, "limit": 100 })),
            )
            .await;
            scan(&mut answers, format!("{path} {name}"), body);
        }
        let body = mcp(served, "loom.browse", &json!({ "query": name, "n": 50 })).await;
        answers.push(Answer::new(format!("loom.browse {name}"), body, &[name]));
    }
    let everything = "SELECT ?s ?p ?o WHERE { ?s ?p ?o }";
    for path in ["/loom/sparql", "/sparql"] {
        let (_, body) = call(
            served.router(),
            "POST",
            path,
            Some(json!({ "query": everything })),
        )
        .await;
        scan(&mut answers, path.to_owned(), body);
    }
    let public: Vec<String> = strings(&contract()["public"]["class_iris"])
        .into_iter()
        .collect();
    scan(
        &mut answers,
        "loom.manifest".to_owned(),
        mcp(served, "loom.manifest", &json!({})).await,
    );
    scan(
        &mut answers,
        "loom.sparql".to_owned(),
        mcp(served, "loom.sparql", &json!({ "query": everything })).await,
    );
    scan(
        &mut answers,
        "loom.resolve public".to_owned(),
        mcp(served, "loom.resolve", &json!({ "iris": public })).await,
    );
    for iri in &public {
        scan(
            &mut answers,
            format!("loom.neighbours {iri}"),
            mcp(
                served,
                "loom.neighbours",
                &json!({ "iri": iri, "limit": 100 }),
            )
            .await,
        );
        for to in &public {
            scan(
                &mut answers,
                format!("loom.paths {iri} {to}"),
                mcp(served, "loom.paths", &json!({ "from": iri, "to": to })).await,
            );
        }
    }
    let asked: Vec<&str> = private_iris.iter().map(String::as_str).collect();
    let mut lookup = Answer::new(
        "loom.resolve private".to_owned(),
        mcp(served, "loom.resolve", &json!({ "iris": private_iris })).await,
        &asked,
    );
    lookup.lookup = true;
    answers.push(lookup);
    for iri in &private_iris {
        let mut lookup = Answer::new(
            format!("loom.neighbours {iri}"),
            mcp(served, "loom.neighbours", &json!({ "iri": iri })).await,
            &[iri],
        );
        lookup.lookup = true;
        answers.push(lookup);
    }
    answers
}

/// Whether `text` holds `needle` as a whole: `urn:ngm:class:tidewell` is not in
/// `urn:ngm:class:tidewell-index`, nor `AI` in `MAIL`.
fn holds(text: &str, needle: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
    text.match_indices(needle).any(|(at, _)| {
        !text[..at].chars().next_back().is_some_and(part)
            && !text[at + needle.len()..].chars().next().is_some_and(part)
    })
}

/// Every string in `value`, object keys included.
fn atoms(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(s) => out.push(s.clone()),
        Value::Array(items) => items.iter().for_each(|v| atoms(v, out)),
        Value::Object(map) => {
            for (key, v) in map {
                out.push(key.clone());
                atoms(v, out);
            }
        }
        _ => {}
    }
}

/// Each `route: needle` where a scanned answer carries one of `needles`.
fn leaks(answers: &[Answer], needles: &BTreeSet<String>) -> Vec<String> {
    leaks_outside(answers, needles, str::to_owned)
}

/// [`leaks`], looking at what `rest` leaves of each string.
fn leaks_outside(
    answers: &[Answer],
    needles: &BTreeSet<String>,
    rest: impl Fn(&str) -> String,
) -> Vec<String> {
    let mut found = BTreeSet::new();
    for answer in answers {
        let mut texts = Vec::new();
        atoms(&answer.scanned(), &mut texts);
        for text in texts {
            let text = rest(&text);
            for needle in needles.iter().filter(|n| holds(&text, n)) {
                found.insert(format!("{}: {needle}", answer.route));
            }
        }
    }
    found.into_iter().collect()
}

/// The tool's own result object (`structuredContent.result`).
fn tool_result(body: &Value) -> &Value {
    &body["result"]["structuredContent"]["result"]
}

#[test]
fn the_vendored_bundle_matches_its_pinned_manifest() {
    let root = bundle();
    let manifest = std::fs::read(root.join("SHA256SUMS")).unwrap();
    assert_eq!(sha256_hex(&manifest), MANIFEST_SHA256, "SHA256SUMS moved");
    let listed: BTreeSet<String> = String::from_utf8(manifest)
        .unwrap()
        .lines()
        .map(|line| {
            let (digest, rel) = line.split_once("  ").expect("sha256sum line");
            assert_eq!(
                sha256_hex(&std::fs::read(root.join(rel)).unwrap()),
                digest,
                "{rel} does not match SHA256SUMS"
            );
            rel.to_owned()
        })
        .collect();
    let present: BTreeSet<String> = files(&root)
        .into_iter()
        .filter(|rel| rel != "SHA256SUMS")
        .collect();
    assert_eq!(present, listed, "a vendored file is not in SHA256SUMS");
}

#[tokio::test]
async fn the_loom_serves_exactly_the_public_classes() {
    let served = served();
    let public = strings(&contract()["public"]["class_iris"]);
    let (_, health) = call(served.router(), "GET", "/health", None).await;
    assert_eq!(health["index_classes"], public.len(), "{health}");
    let resolved = mcp(&served, "loom.resolve", &json!({ "iris": public })).await;
    for entry in tool_result(&resolved)["requested"]
        .as_array()
        .expect("requested")
    {
        assert_eq!(
            entry["found"], true,
            "a public class is not served: {entry}"
        );
    }
    let private: Vec<String> = private_identities().into_iter().collect();
    let resolved = mcp(&served, "loom.resolve", &json!({ "iris": private })).await;
    for entry in tool_result(&resolved)["requested"]
        .as_array()
        .expect("requested")
    {
        assert_eq!(
            entry["found"], false,
            "a private identity is served: {entry}"
        );
        assert_eq!(entry["title"], Value::Null, "{entry}");
    }
}

#[tokio::test]
async fn no_read_path_exports_a_private_identity() {
    let served = served();
    let answers = every_read(&served).await;
    let found = leaks(&answers, &private_identities());
    assert!(
        found.is_empty(),
        "private identities leave the Loom:\n{}",
        found.join("\n")
    );
    for answer in answers.iter().filter(|a| a.lookup) {
        let result = tool_result(&answer.body);
        let entries = result["requested"]
            .as_array()
            .cloned()
            .unwrap_or_else(|| vec![result.clone()]);
        for entry in entries {
            assert_eq!(entry["found"], false, "{}: {entry}", answer.route);
        }
    }
}

/// Where an answer carries a private page's own content, or its name or slug
/// outside the text the contract publishes as written.
///
/// Names are compared in their own letter case: ontomark only warns about
/// another one.
fn private_text(answers: &[Answer]) -> Vec<String> {
    let contract = contract();
    let mut allowed: Vec<String> = Vec::new();
    for (list, field) in [("free_text", "text"), ("public_titles", "title")] {
        for entry in contract[list].as_array().expect(list) {
            allowed.push(entry[field].as_str().expect(field).to_owned());
        }
    }
    allowed.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let rest = |s: &str| {
        allowed
            .iter()
            .fold(s.to_owned(), |s, text| s.replace(text.as_str(), "\u{0}"))
    };
    let mut names = private_pages("names");
    names.extend(private_pages("slugs"));
    let mut found = leaks(answers, &private_pages("content"));
    found.extend(leaks_outside(answers, &names, rest));
    found
}

/// Nothing a private page says of itself is served, and its name is served only
/// where the contract says a public page's own text has it.
#[tokio::test]
async fn no_read_path_exports_a_private_name() {
    let served = served();
    let status = served.state.graph.status();
    assert!(status.available, "{:?}", status.error);
    assert_eq!(status.rejected_statements, 0, "nothing hides a name");
    let answers = every_read(&served).await;
    let found = private_text(&answers);
    assert!(
        found.is_empty(),
        "private names or content leave the Loom:\n{}",
        found.join("\n")
    );
    // The scan sees names at all: the allowed ones are served as written.
    assert!(
        leaks(&answers, &private_pages("names"))
            .contains(&"/loom/sparql: Hidden Prototype".to_owned()),
        "no answer holds an allowed name, so the scan above says nothing"
    );
}

/// The scan above finds a leak in each shape it could take: a bare label in the
/// graph, a slug among an entry's relations, and a slug or a name in its text.
#[tokio::test]
async fn a_planted_private_name_is_found_on_every_path_that_serves_it() {
    let anchor = "https://narrativegoldmine.com/class/public-anchor";
    for bare in ["Hidden Prototype", "soundcheck", "AI"] {
        let served = served_after(|data| {
            let path = data.join("ontology.ttl");
            let ttl = std::fs::read_to_string(&path).unwrap();
            let label = format!(
                "\n<{anchor}> <http://www.w3.org/2004/02/skos/core#altLabel> \"{bare}\" .\n"
            );
            std::fs::write(&path, ttl + &label).unwrap();
        });
        let found = private_text(&every_read(&served).await);
        for route in ["/loom/sparql", "/sparql", "loom.sparql"] {
            let leak = format!("{route}: {bare}");
            assert!(found.contains(&leak), "{leak} is missed: {found:?}");
        }
    }

    let served = served_after(|data| {
        let path = data.join("scaffold-index.json");
        let mut index: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let entry = &mut index["classes"]["public-anchor"];
        assert!(entry.is_object(), "the index has the public anchor");
        entry["rel"]["requires"] = json!(["private-diary"]);
        let text = entry["d"].as_str().expect("a definition").to_owned();
        entry["d"] = json!(format!("{text} See hidden-prototype and Held Scratch."));
        std::fs::write(&path, index.to_string()).unwrap();
    });
    let found = private_text(&every_read(&served).await);
    for needle in ["private-diary", "hidden-prototype", "Held Scratch"] {
        assert!(
            found.iter().any(|f| f.ends_with(&format!(": {needle}"))),
            "{needle} is missed: {found:?}"
        );
    }
}

/// The permission is what publishes a name: without the owner's list the pinned
/// ontomark refuses the build and writes nothing for the Loom to load.
#[test]
fn a_private_name_the_owner_does_not_allow_refuses_the_build() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    copy_tree(&bundle().join("vault"), &repo);
    std::fs::remove_file(repo.join("ontology/allowed-private-names.yaml")).unwrap();
    let out = dir.path().join("out");
    let error = build_fixture(&repo, &out).expect_err("a name nobody allowed is refused");
    let error = format!("{error:#}");
    assert!(error.contains("PRIVATE_NAME_IN_PUBLIC_TEXT"), "{error}");
    assert!(
        !out.join("data/.generation.json").exists(),
        "a refused build leaves no generation"
    );
}

// ontomark percent-encodes the source URL with a `[` in this fixture, so the
// graph store leaves nothing out. (0.16.0 wrote it as it was, and the store left
// out the seven statements that named it.)
#[tokio::test]
async fn the_graph_serves_exactly_the_public_classes_and_the_version_iri() {
    let served = served();
    let status = served.state.graph.status();
    assert!(
        status.available,
        "the graph store refused the build: {:?}",
        status.error
    );
    assert_eq!(status.rejected_statements, 0, "{:?}", status.rejected);
    let (code, body) = call(
        served.router(),
        "POST",
        "/loom/sparql",
        Some(json!({ "query":
            "PREFIX vc: <https://narrativegoldmine.com/ns/v1#> \
             SELECT DISTINCT ?c WHERE { ?c vc:slug ?slug }" })),
    )
    .await;
    assert!(code.is_success(), "{body}");
    let got: BTreeSet<String> = body
        .to_string()
        .split('"')
        .filter_map(|s| s.strip_prefix("https://narrativegoldmine.com/class/"))
        .map(|slug| format!("urn:ngm:class:{}", slug.trim_end_matches('>')))
        .collect();
    assert_eq!(got, strings(&contract()["public"]["class_iris"]));
    let digest = marker_digest(&served);
    let (_, health) = call(served.router(), "GET", "/health", None).await;
    // The whole graph is served, and nothing says otherwise.
    assert_ne!(health["graph"]["partial"], true, "{health}");
    assert_ne!(health["generation"]["partial"], true, "{health}");
    let manifest = mcp(&served, "loom.manifest", &json!({})).await;
    let degraded = manifest["result"]["structuredContent"]["result"]["degraded"].to_string();
    assert!(!degraded.contains("graph-partial"), "{degraded}");
    assert_eq!(
        health["graph"]["version_iri"],
        format!("{ONTOLOGY_IRI}/{digest}"),
        "/health names the served ontology's owl:versionIRI: {health}"
    );
}

fn marker_digest(served: &Served) -> String {
    let marker: Value =
        serde_json::from_slice(&std::fs::read(served.data.join(".generation.json")).unwrap())
            .unwrap();
    marker["ontology_digest"]
        .as_str()
        .expect("the build records it")
        .to_owned()
}

#[tokio::test]
async fn health_reports_the_ontology_digest_of_the_served_generation() {
    let served = served();
    let digest = marker_digest(&served);
    let (_, health) = call(served.router(), "GET", "/health", None).await;
    assert_eq!(
        health["generation"]["ontology_digest"], digest,
        "/health names the generation's ontology digest: {health}"
    );
    assert_eq!(
        health["serving_bundle"]["identity"]["generation"]["ontology_digest"], digest,
        "{health}"
    );
    let (_, generation) = call(served.router(), "GET", "/loom/generation", None).await;
    assert!(
        generation.to_string().contains(&digest),
        "/loom/generation carries the ontology digest: {generation}"
    );
}

/// `/health` reports the producer the Loom pins and whether the private-name
/// conformance test runs for it, and those claims are held to this file and
/// to the workspace manifest, so they cannot drift from what is tested.
#[tokio::test]
async fn health_reports_the_pinned_producer_and_whether_the_private_name_test_runs() {
    use loom_facade::producer::{ONTOMARK_COMPILE_PIN, PRIVATE_NAME_CONFORMANCE_ACTIVE};

    // The flag says what this file does: the test is ignored exactly when the
    // flag says it is not active.
    let source = include_str!("ontomark_adversarial_bundle.rs");
    let at = source
        .find("async fn no_read_path_exports_a_private_name()")
        .expect("the private-name test exists");
    let attributes = &source[source[..at].rfind("#[tokio::test]").expect("its attribute")..at];
    assert_eq!(
        attributes.contains("#[ignore"),
        !PRIVATE_NAME_CONFORMANCE_ACTIVE,
        "producer::PRIVATE_NAME_CONFORMANCE_ACTIVE disagrees with the test's #[ignore]"
    );
    // The compile pin is the workspace manifest's.
    let manifest = include_str!("../../../Cargo.toml");
    assert!(
        manifest.contains(&format!(
            "ontomark-compile = {{ version = \"{ONTOMARK_COMPILE_PIN}\""
        )),
        "producer::ONTOMARK_COMPILE_PIN is not the workspace's ontomark-compile pin"
    );

    let served = served();
    let (_, health) = call(served.router(), "GET", "/health", None).await;
    let producer = &health["producer"];
    assert_eq!(producer["ontomark_release"], "v0.17.2", "{producer}");
    assert_eq!(producer["ontomark_compile"], ONTOMARK_COMPILE_PIN);
    assert_eq!(
        producer["adversarial_fixture_manifest_sha256"],
        MANIFEST_SHA256
    );
    assert_eq!(
        producer["private_name_conformance_active"],
        PRIVATE_NAME_CONFORMANCE_ACTIVE
    );
    assert_eq!(
        producer["warning"].is_string(),
        !PRIVATE_NAME_CONFORMANCE_ACTIVE,
        "{producer}"
    );
}
