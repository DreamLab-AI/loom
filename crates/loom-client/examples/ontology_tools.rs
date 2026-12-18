//! Browse the corpus, read the best hit and show its neighbours.
//!
//! ```text
//! LOOM_BASE_URL=http://loom:8080/v1 cargo run -p loom-client --example ontology_tools -- "confidence gate"
//! ```
//!
//! Set `LOOM_AUTH_TOKEN` for a node that requires caller tokens.

use loom_client::{BrowseKind, LoomClient};

#[tokio::main]
async fn main() -> Result<(), loom_client::Error> {
    let query = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "ontology".to_owned());
    let client = LoomClient::from_env();

    let tools = client.tools().await?;
    let names: Vec<&str> = tools
        .specs()
        .iter()
        .map(|spec| spec.function_name.as_str())
        .collect();
    println!("tools: {}", names.join(", "));

    let found = client.browse(&query, BrowseKind::Any, Some(3)).await?;
    println!(
        "generation: {}",
        found
            .grounding
            .generation
            .as_deref()
            .unwrap_or("unreported")
    );
    let Some(iri) = found.result["candidates"][0]["iri"].as_str() else {
        println!("no candidates for {query:?}");
        return Ok(());
    };
    println!("best hit: {iri}");

    let read = client.resolve(&[iri]).await?;
    println!(
        "resolve: status {} corpus_backed {} (~{} tokens)",
        read.grounding.status.as_deref().unwrap_or("unreported"),
        read.grounding.corpus_backed,
        read.result["approx_tokens"]
    );

    let near = client.neighbours(iri, Some(5)).await?;
    println!("is_a: {}", near.result["is_a"]);
    Ok(())
}
