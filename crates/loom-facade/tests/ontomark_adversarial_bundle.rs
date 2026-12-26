//! ontomark's adversarial fixture bundle, served by the Loom (VisionFlow audit,
//! 20 December 2026, census item 9; ADR-141, ADR-142).
//!
//! `tests/fixtures/ontomark-adversarial/` is ontomark's
//! `conformance/adversarial/`, vendored by hash: [`MANIFEST_SHA256`] pins its
//! `SHA256SUMS`, which lists every other file. It is an early copy, taken before
//! the bundle was released and without its lists of artefact hashes. To
//! re-vendor, copy the directory from a newer ontomark, check it with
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
//! * no response carries an identity the contract says is never exported;
//! * `/health` reports the generation's ontology digest, and the served
//!   ontology's `owl:versionIRI` agreeing with it.
//!
//! While the pin is 0.16.0, `/health` reports `producer.private_name_conformance_active:
//! false` with a warning, and the service warns at start-up
//! (`loom_facade::producer`); the last test here holds those claims to this
//! file. The re-vendoring checklist for the next ontomark release is in
//! `docs/published-generation-reload.md` ("When ontomark releases").
//!
//! One test waits for an ontomark release after 0.16.0 and is ignored:
//! `no_read_path_exports_a_private_name`. 0.16.0 publishes a source `locator`
//! naming a private page as written, and it writes a source URL containing `[`
//! unencoded. In this fixture the two meet on one source: the graph store leaves
//! that source's annotation out for its address, and the private name goes with
//! it. So the ignored test would pass today, for the wrong reason, and must not
//! be un-ignored on the strength of that. The test after it puts the locator on
//! an address that loads and pins the leak. At the next ontomark release bump the
//! workspace `ontomark-compile` and `ontomark-profile-estate` and remove the
//! `#[ignore]`.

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

/// Build the fixture with the pinned ontomark and serve its `data/`.
fn served() -> Served {
    served_after(|_| ())
}

/// [`served`], with `edit` applied to the copy of the vault that is built (the
/// vendored files are pinned and never change).
fn served_after(edit: impl FnOnce(&Path)) -> Served {
    use ontomark_compile::build::{self, Scope};
    use ontomark_compile::input::vocabulary::Vocabulary;

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    copy_tree(&bundle().join("vault"), &repo);
    edit(&repo);
    let out = dir.path().join("out");
    let build_contract = &contract()["build"];
    let options = build::Options {
        vault_root: repo.join("knowledge"),
        out: out.clone(),
        repo_root: repo.clone(),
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
        scope: Scope::Public,
        certificate_out: None,
    };
    let vocab = Vocabulary::load(repo.join("ontology/vocabulary.yaml")).unwrap();
    build::run(
        &options,
        &ontomark_profile_estate::profile(),
        &vocab,
        &ontomark_compile::whelk::WhelkEl,
    )
    .expect("the pinned ontomark builds the fixture");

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
    let names = [
        "Hidden Prototype",
        "Private Diary",
        "Held Scratch",
        "Public Anchor",
        "Carrier Synonym",
        "Successor Name",
        "Original Name",
        "Adversarial Root",
        "Visibility Split",
        "Prototype",
    ];
    let private_iris: Vec<String> = strings(&contract()["never_exported"]["identities"])
        .into_iter()
        .collect();
    let mut answers = Vec::new();

    for path in ["/health", "/loom/generation", "/generation", "/v1/models"] {
        let (_, body) = call(served.router(), "GET", path, None).await;
        scan(&mut answers, path.to_owned(), body);
    }
    for name in names {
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

/// Each `route: needle` where a scanned answer carries one of `needles`.
fn leaks(answers: &[Answer], needles: &BTreeSet<String>) -> Vec<String> {
    let mut found = Vec::new();
    for answer in answers {
        let text = answer.scanned().to_string();
        for needle in needles {
            if text.contains(needle.as_str()) {
                found.push(format!("{}: {needle}", answer.route));
            }
        }
    }
    found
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
    let private: Vec<String> = strings(&contract()["never_exported"]["identities"])
        .into_iter()
        .collect();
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
    let found = leaks(
        &answers,
        &strings(&contract()["never_exported"]["identities"]),
    );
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

#[tokio::test]
#[ignore = "says nothing under ontomark 0.16.0: that release publishes a source `locator` \
            naming a private page (vc:sourceLocator), but the fixture's only such locator is on an \
            address that does not parse, so the graph store leaves it out and the name with it. \
            The leak itself is pinned by the test below; un-ignore with the ontomark bump"]
async fn no_read_path_exports_a_private_name() {
    let served = served();
    assert!(
        served.state.graph.status().available,
        "the graph must load for this test to mean anything"
    );
    let answers = every_read(&served).await;
    let found = leaks(&answers, &strings(&contract()["never_exported"]["text"]));
    assert!(
        found.is_empty(),
        "private names leave the Loom:\n{}",
        found.join("\n")
    );
}

/// The leak the ignored test above is about, where it can be seen.
///
/// In the fixture the locator naming a private page sits on the one source whose
/// address does not parse, so the graph store leaves the whole annotation out
/// and the name with it: the ignored test then finds nothing, whatever ontomark
/// does. Here the same locator is on an address that loads.
///
/// ontomark 0.16.0 publishes it as written and the Loom serves it over SPARQL.
/// This test says so while `producer::PRIVATE_NAME_CONFORMANCE_ACTIVE` is
/// `false`, so nobody can read the ignored test's silence as safety; it fails as
/// soon as the pinned ontomark stops publishing the name, and once the constant
/// is `true` it requires that nothing leaks.
#[tokio::test]
async fn a_private_name_in_the_locator_of_a_loadable_source_leaks_exactly_while_we_say_so() {
    use loom_facade::producer::PRIVATE_NAME_CONFORMANCE_ACTIVE;

    let served = served_after(|repo| {
        let page = repo.join("knowledge/Public Anchor.md");
        let text = std::fs::read_to_string(&page).unwrap();
        let mended = text.replace("author[0]=17", "author=17");
        assert_ne!(text, mended, "the fixture's bad address moved");
        assert!(mended.contains("author=17', rel: reference, locator: 'the passage on Hidden"));
        std::fs::write(&page, mended).unwrap();
    });
    let status = served.state.graph.status();
    assert!(status.available, "{:?}", status.error);
    assert_eq!(status.rejected_statements, 0, "nothing hides the locator");
    let answers = every_read(&served).await;
    let found = leaks(&answers, &strings(&contract()["never_exported"]["text"]));
    let expected: &[&str] = if PRIVATE_NAME_CONFORMANCE_ACTIVE {
        &[]
    } else {
        &[
            "/loom/sparql: Hidden Prototype",
            "/sparql: Hidden Prototype",
            "loom.sparql: Hidden Prototype",
        ]
    };
    assert_eq!(found, expected, "the private names that leave the Loom");
}

// No longer ignored: ontomark 0.16.0 writes one source URL with an unencoded
// `[` here, and the graph store now leaves the statements naming it out
// (named in `rejected`) instead of refusing ontology.ttl. Once a release carrying
// that release is pinned, nothing is left out.
#[tokio::test]
async fn the_graph_serves_exactly_the_public_classes_and_the_version_iri() {
    let served = served();
    let status = served.state.graph.status();
    assert!(
        status.available,
        "the graph store refused the build: {:?}",
        status.error
    );
    assert!(
        status
            .rejected
            .iter()
            .all(|r| r.contains("invalid IRI") && r.contains('[')),
        "only the unencoded-bracket source URL and its axiom annotation may be left out: {:?}",
        status.rejected
    );
    // The URL appears twice: as the class's `dc:source` and as the
    // `owl:annotatedTarget` of the axiom annotation that carries its locator.
    // The annotation is left out as a unit (its type, property, source,
    // target, locator and relation), never in part: seven statements.
    assert_eq!(status.rejected_statements, 7, "{:?}", status.rejected);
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
    // The generation is marked partial, with the exact count and the digest of
    // the graph that is served (not the bundle's `ontology_digest`).
    assert_eq!(health["graph"]["rejected_statements"], 7, "{health}");
    assert_eq!(health["graph"]["partial"], true, "{health}");
    assert_eq!(health["generation"]["partial"], true, "{health}");
    let served_digest = health["graph"]["served_graph_digest"]
        .as_str()
        .expect("/health carries the served graph's digest");
    assert!(served_digest.starts_with("sha256:"), "{served_digest}");
    assert!(!served_digest.contains(&digest), "{served_digest} {digest}");
    let manifest = mcp(&served, "loom.manifest", &json!({})).await;
    let degraded = manifest["result"]["structuredContent"]["result"]["degraded"].to_string();
    assert!(degraded.contains("graph-partial"), "{degraded}");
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
    assert_eq!(producer["ontomark_release"], "v0.16.0", "{producer}");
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
