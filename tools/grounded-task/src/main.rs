//! Private, deterministic analytical tasks over a local Loom generation.
use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

mod memory;
mod podcast;

#[derive(Parser)]
struct Cli {
    /// Local compact ontology.jsonld published by Ontomark
    #[arg(long)]
    ontology: PathBuf,
    /// Local visionGraph root (only needed for podcast tasks)
    #[arg(long)]
    vault: Option<PathBuf>,
    /// Explicitly scoped CSV or JSON array of records
    #[arg(long)]
    records: Option<PathBuf>,
    /// Approved private Procedure page to reuse or replay
    #[arg(long, requires = "sha256")]
    procedure: Option<PathBuf>,
    /// Independently reviewed digest of the Procedure page
    #[arg(long, requires = "procedure")]
    sha256: Option<String>,
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    /// Count and cite records for an exact concept label
    Run(Query),
    /// Recompute using caller-supplied roots and compare the entire graph
    Replay { report: PathBuf },
    /// Run a locally reviewed query pinned by its SHA-256 digest
    Reuse,
}
#[derive(clap::Args, Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Query {
    concept: String,
    #[arg(long, default_value = "")]
    contains: String,
    #[arg(long, default_value_t = 20)]
    limit: usize,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    concept: String,
    source: String,
    text: String,
}

#[derive(Default)]
struct Graph {
    nodes: Vec<Value>,
    reads: BTreeMap<String, String>,
    matches: usize,
    cited: usize,
}
fn hash(s: &str) -> String {
    format!("{:x}", Sha256::digest(s.as_bytes()))
}
fn read(path: &Path, max: u64) -> Result<String> {
    ensure!(
        path.symlink_metadata()?.is_file(),
        "expected regular file {}",
        path.display()
    );
    let mut s = String::new();
    fs::File::open(path)?.take(max + 1).read_to_string(&mut s)?;
    ensure!(s.len() as u64 <= max, "input too large");
    Ok(s)
}
impl Graph {
    fn load(&mut self, key: &str, path: &Path, max: u64) -> Result<String> {
        let s = read(path, max).with_context(|| path.display().to_string())?;
        let digest = hash(&s);
        if let Some(prev) = self.reads.insert(key.to_owned(), digest.clone()) {
            ensure!(prev == digest, "file changed during run")
        }
        Ok(s)
    }
    fn node(&mut self, kind: &str, detail: Value, inputs: Vec<usize>) -> usize {
        let id = self.nodes.len();
        self.nodes
            .push(json!({"id":id,"kind":kind,"detail":detail,"inputs":inputs}));
        id
    }
    fn ground(&mut self, path: &Path, q: &Query) -> Result<String> {
        let data = self.load("ontology", path, 128 << 20)?;
        let doc: Value = serde_json::from_str(&data)?;
        let graph = doc["@graph"].as_array().context("missing @graph")?;
        let versions: Vec<_> = graph
            .iter()
            .filter(|x| x["instanceOf"] == "owl:Ontology")
            .filter_map(|x| x["owl:versionIRI"]["@id"].as_str())
            .collect();
        ensure!(
            versions.len() == 1 && !versions[0].is_empty(),
            "expected one version IRI"
        );
        let hits: Vec<_> = graph
            .iter()
            .filter(|x| {
                matches!(x["instanceOf"].as_str(), Some("owl:Class" | "skos:Concept"))
                    && x["rdfs:label"]["@value"]
                        .as_str()
                        .is_some_and(|s| s.to_lowercase() == q.concept.to_lowercase())
            })
            .collect();
        ensure!(
            hits.len() == 1,
            "expected one concept, found {}",
            hits.len()
        );
        let id = hits[0]["@id"].as_str().context("missing concept ID")?;
        let iri = if let Some(name) = id.strip_prefix("ngm:") {
            format!(
                "{}{name}",
                doc["@context"]["ngm"]
                    .as_str()
                    .context("missing ngm prefix")?
            )
        } else {
            id.into()
        };
        self.node(
            "concept",
            json!({"iri":iri,"generation":versions[0],"label":q.concept,"contains":q.contains,"limit":q.limit}),
            vec![],
        );
        Ok(iri)
    }
    fn records(&mut self, path: &Path, q: &Query, iri: &str) -> Result<()> {
        let data = self.load("records", path, 16 << 20)?;
        let rows: Vec<Record> = match path.extension().and_then(|e| e.to_str()) {
            Some("json") => serde_json::from_str(&data)?,
            Some("csv") => csv::Reader::from_reader(data.as_bytes())
                .deserialize()
                .collect::<csv::Result<_>>()?,
            _ => anyhow::bail!("expected csv or json"),
        };
        for (i, row) in rows.into_iter().enumerate() {
            ensure!(
                !row.source.trim().is_empty()
                    && !row.text.trim().is_empty()
                    && !row.concept.trim().is_empty(),
                "empty field"
            );
            if row.concept == iri && q.accepts(&row.text) {
                self.matches += 1;
                if self.cited < q.limit {
                    self.node(
                        "record",
                        json!({"row":i+1,"source":row.source,"text":row.text}),
                        vec![0],
                    );
                    self.cited += 1;
                }
            }
        }
        Ok(())
    }
}
impl Query {
    fn accepts(&self, text: &str) -> bool {
        text.to_lowercase().contains(&self.contains.to_lowercase())
    }
}
fn run(cli: &Cli, query: Option<&Query>) -> Result<Value> {
    let at = chrono::Utc::now();
    let (query, procedure) = match query {
        Some(q) => {
            ensure!(cli.procedure.is_none(), "use reuse for a procedure");
            (q.clone(), Value::Null)
        }
        None => memory::procedure(cli, at)?,
    };
    let q = &query;
    ensure!(
        (1..=100).contains(&q.limit)
            && !q.concept.trim().is_empty()
            && q.concept.len() <= 200
            && q.contains.len() <= 200,
        "invalid query or limit"
    );
    ensure!(
        cli.vault.is_some() || cli.records.is_some(),
        "supply --vault or --records"
    );
    let mut g = Graph::default();
    let iri = g.ground(&cli.ontology, q)?;
    if let Some(vault) = &cli.vault {
        g.podcasts(vault, q, at)?;
    }
    if let Some(path) = &cli.records {
        g.records(path, q, &iri)?;
    }
    let inputs = (0..g.nodes.len())
        .filter(|&i| g.nodes[i]["kind"] != "episode")
        .collect();
    let count = g.node(
        "count",
        json!({"unit":"displayed records","value":g.cited,"truncated":g.matches>g.cited}),
        inputs,
    );
    g.node(
        "answer",
        json!({
            "basis":"lexical or explicit record binding",
            "result":if g.cited==0{"not_asserted"}else{"reported"},
            "displayed_records":g.cited,
            "truncated":g.matches>g.cited,
            "review_required":true
        }),
        vec![count],
    );
    let report = json!({"format":"grounded-task/v1","visibility":"private","procedure":procedure,"query":q,"reads":g.reads,"nodes":g.nodes});
    ensure!(
        serde_json::to_vec_pretty(&report)?.len() < 8 << 20,
        "reduce limit to fit 8 MiB"
    );
    Ok(report)
}
fn main() -> Result<()> {
    let cli = Cli::parse();
    match &cli.action {
        Action::Run(q) => println!("{}", serde_json::to_string_pretty(&run(&cli, Some(q))?)?),
        Action::Replay { report } => {
            let old: Value = serde_json::from_str(&read(report, 8 << 20)?)?;
            let q: Query = serde_json::from_value(old["query"].clone())?;
            ensure!(
                run(&cli, old["procedure"].is_null().then_some(&q))? == old,
                "replay mismatch: check inputs, query and result"
            );
            println!("Replay matched");
        }
        Action::Reuse => println!("{}", serde_json::to_string_pretty(&run(&cli, None)?)?),
    }
    Ok(())
}
