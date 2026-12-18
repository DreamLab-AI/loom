//! build-lake-rvdb --records <concept-records.jsonl> --generation <scaffold-index "generated"> --out <x.rvdb>
//! Embeds each record's `text` (as production stage_corpus does) with the locked
//! Loom embedder (XINFERENCE_URL) and writes the serving artefact + sidecar via
//! loom_vector_ruvector::artifact::write_serving_artifact (same path as export_corpus).
use loom_embed_xinference::{EmbeddingProvider, XinferenceEmbedder};
use ruvector_core::types::VectorEntry;
use std::path::PathBuf;

type E = Box<dyn std::error::Error + Send + Sync>;

#[tokio::main]
async fn main() -> Result<(), E> {
    let (mut records, mut generation, mut out, mut dump) = (None, None, None, None::<PathBuf>);
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let v = it.next().ok_or("missing value")?;
        match a.as_str() {
            "--records" => records = Some(PathBuf::from(v)),
            "--generation" => generation = Some(v),
            "--out" => out = Some(PathBuf::from(v)),
            "--dump" => dump = Some(PathBuf::from(v)),
            o => return Err(format!("unknown arg {o}").into()),
        }
    }
    let (records, generation, out) = (
        records.ok_or("--records")?,
        generation.ok_or("--generation")?,
        out.ok_or("--out")?,
    );
    let mut ids = Vec::new();
    let mut texts = Vec::new();
    for line in std::fs::read_to_string(&records)?.lines().filter(|l| !l.trim().is_empty()) {
        let v: serde_json::Value = serde_json::from_str(line)?;
        let slug = v["id"].as_str().ok_or("record without id")?;
        // Production key is the IRI: urn:ngm:class:<slug> (stage_corpus.rs header).
        ids.push(format!("urn:ngm:class:{slug}"));
        texts.push(v["text"].as_str().ok_or("record without text")?.to_owned());
    }
    let emb = XinferenceEmbedder::from_env();
    let mut entries = Vec::with_capacity(ids.len());
    let mut i = 0;
    for chunk in texts.chunks(32) {
        let vecs = emb.embed_batch(chunk).await?;
        for v in vecs {
            entries.push(VectorEntry { id: Some(ids[i].clone()), vector: v, metadata: None });
            i += 1;
        }
        eprintln!("embedded {i}/{}", texts.len());
    }
    if let Some(d) = dump {
        let m: Vec<_> = entries.iter().map(|e| serde_json::json!({"id": e.id, "v": e.vector})).collect();
        std::fs::write(d, serde_json::to_string(&m)?)?;
    }
    let n = loom_vector_ruvector::artifact::write_serving_artifact(&out, &entries, &generation, "loom-semantic-lake-build")?;
    println!("wrote {n} vectors -> {} (generation {generation})", out.display());
    Ok(())
}
