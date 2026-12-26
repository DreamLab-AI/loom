//! `MirrorStore` — the `GenerationStore` read side (§11.6). Ports the Python
//! façade's `_generation()` best-source-first resolution and adds
//! `verify_atomicity` (re-hash every recorded artifact sha, incl. the `.rvdb`
//! sidecar), the atomicity check the mirror's `.generation.json` commit marker
//! promises (ADR-136 D4).
//!
//! SCOPE (ADR-135 closeout): this store is the **disk view** — what the data
//! directory says RIGHT NOW. It is deliberately not the serving identity any
//! more. `LoadedBundle` (see `bundle.rs`) captures the generation of the content
//! a process actually loaded, and that is what `/health`, `/loom/generation` and
//! every grounding object report. `MirrorStore` remains so the façade can show
//! the disk view BESIDE the loaded one, which is precisely how a promotion that
//! has not been activated becomes visible instead of being mistaken for a
//! serving change.
//!
//! Best source first, exactly as Python:
//!   1. `build-manifest.json` (commitSha/buildId — WS-A, when upstream ships it);
//!   2. `.generation.json` (the atomic commit marker — proof the served set is
//!      ONE verified generation, never mixed-build);
//!   3. the scaffold index's own `generated` stamp (barest pre-manifest fallback).
//!
//! # Two commit-marker shapes, one reader (ADR-141)
//!
//! `.generation.json` exists in two shapes and this reader accepts both:
//!
//! | Shape | Identity | Artefacts | Emitted by |
//! |---|---|---|---|
//! | **ontomark build** (C3) | `id: "visionGraph@<sha>"`, `commit`, `content_digest`, `class_count`, `page_count`, `vocabulary_version`, `stale_after` | `artifacts: [ {name, sha256, bytes} ]` | `ontomark build` |
//! | **mirror** (legacy) | `generation: "<ISO stamp>"`, `promoted_at`, `cluster_span_seconds` | `artifacts: { name: {sha256, bytes} }` | `app/mirror.sh` |
//!
//! This is a READER-side superset, not a served compatibility shim: the
//! grounding contract and `/loom/generation` have one shape whichever marker
//! was read. The live HP node still carries a mirror marker until the first
//! `ontomark build` promotion, and a reader that refused it would take the node
//! down to gain nothing.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use loom_domain::{
    ArtifactSha, Generation, GenerationId, GenerationSource, GenerationStore, LoomError,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Reads the generation identity from a mirror data directory. Cheap to clone
/// (just the dir path); every read hits the filesystem so a promote is picked up
/// without a restart.
#[derive(Debug, Clone)]
pub struct MirrorStore {
    data_dir: PathBuf,
    /// The scaffold index filename inside `data_dir` (the pre-manifest fallback
    /// source). Kept explicit so a non-default `ONTOLOGY_INDEX` still resolves.
    index_file: String,
}

impl MirrorStore {
    /// Build from the scaffold-index path (the façade's `ONTOLOGY_INDEX`); the
    /// data directory is its parent, matching Python's `dirname(INDEX)`.
    #[must_use]
    pub fn new(index_path: &str) -> Self {
        let p = Path::new(index_path);
        let data_dir = p
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let index_file = p.file_name().map_or_else(
            || "scaffold-index.json".to_owned(),
            |f| f.to_string_lossy().into_owned(),
        );
        Self {
            data_dir,
            index_file,
        }
    }

    /// The data directory this store reads (the bundle module resolves the
    /// same directory, so it is shared rather than recomputed).
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// The scaffold index filename inside [`Self::data_dir`].
    #[must_use]
    pub fn index_file(&self) -> &str {
        &self.index_file
    }

    /// The `.generation.json` commit marker's artefact digests, as recorded.
    /// `None` when there is no readable marker.
    #[must_use]
    pub fn marker_artifacts(&self) -> Option<Vec<ArtifactSha>> {
        let raw = std::fs::read_to_string(self.generation_manifest_path()).ok()?;
        let m: Value = serde_json::from_str(&raw).ok()?;
        Some(parse_artifacts(&m))
    }

    /// Whether a readable `.generation.json` commit marker exists.
    #[must_use]
    pub fn has_commit_marker(&self) -> bool {
        std::fs::read_to_string(self.generation_manifest_path())
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .is_some()
    }

    /// The commit-marker path (`<data_dir>/.generation.json`).
    #[must_use]
    pub fn commit_marker_path(&self) -> PathBuf {
        self.generation_manifest_path()
    }

    fn build_manifest(&self) -> Option<Generation> {
        let raw = std::fs::read_to_string(self.data_dir.join("build-manifest.json")).ok()?;
        let m: Value = serde_json::from_str(&raw).ok()?;
        let commit_sha = str_field(&m, "commitSha");
        let build_id = str_field(&m, "buildId");
        // Identity prefers commitSha, then buildId (Python keys both).
        let id = commit_sha
            .clone()
            .or_else(|| build_id.clone())
            .unwrap_or_else(|| "build-manifest".to_owned());
        Some(Generation {
            id: GenerationId(id),
            built_by: None,
            source: GenerationSource::BuildManifest,
            generated_at: str_field(&m, "generatedAt"),
            commit_sha,
            promoted_at: None,
            promoted_by: None,
            previous_generation: None,
            cluster_span_seconds: None,
            artifacts: Vec::new(),
            verified_single_generation: true,
            class_count: None,
            content_digest: None,
            page_count: None,
            ontology_digest: None,
            vocabulary_version: None,
            stale_after: None,
        })
    }

    /// The `.generation.json` commit marker in either shape — the `ontomark build`
    /// generation (C3) or the legacy mirror marker. See the module docs.
    fn generation_marker(&self) -> Option<Generation> {
        let raw = std::fs::read_to_string(self.generation_manifest_path()).ok()?;
        let m: Value = serde_json::from_str(&raw).ok()?;
        if let Some(id) = str_field(&m, "id").filter(|id| !id.is_empty()) {
            return Some(vault_build_generation(&m, id));
        }
        let generated_at = str_field(&m, "generation");
        let id = generated_at.clone().unwrap_or_else(|| "mirror".to_owned());
        Some(Generation {
            id: GenerationId(id),
            built_by: None,
            source: GenerationSource::MirrorManifest,
            generated_at,
            commit_sha: None,
            promoted_at: str_field(&m, "promoted_at"),
            promoted_by: None,
            previous_generation: None,
            cluster_span_seconds: m.get("cluster_span_seconds").and_then(Value::as_f64),
            artifacts: parse_artifacts(&m),
            verified_single_generation: true,
            class_count: None,
            content_digest: None,
            page_count: None,
            ontology_digest: None,
            vocabulary_version: None,
            stale_after: None,
        })
    }

    fn scaffold_index_stamp(&self) -> Generation {
        let path = self.data_dir.join(&self.index_file);
        match std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        {
            Some(d) => {
                let generated = str_field(&d, "generated");
                let class_count = d
                    .get("counts")
                    .and_then(|c| c.get("classes"))
                    .and_then(Value::as_u64)
                    .and_then(|n| usize::try_from(n).ok());
                Generation {
                    id: GenerationId(
                        generated
                            .clone()
                            .unwrap_or_else(|| "scaffold-index".to_owned()),
                    ),
                    built_by: None,
                    source: GenerationSource::ScaffoldIndex,
                    generated_at: generated,
                    commit_sha: None,
                    promoted_at: None,
                    promoted_by: None,
                    previous_generation: None,
                    cluster_span_seconds: None,
                    artifacts: Vec::new(),
                    verified_single_generation: false,
                    class_count,
                    content_digest: None,
                    page_count: None,
                    ontology_digest: None,
                    vocabulary_version: None,
                    stale_after: None,
                }
            }
            None => Generation {
                id: GenerationId("unavailable".to_owned()),
                built_by: None,
                source: GenerationSource::Unavailable,
                generated_at: None,
                commit_sha: None,
                promoted_at: None,
                promoted_by: None,
                previous_generation: None,
                cluster_span_seconds: None,
                artifacts: Vec::new(),
                verified_single_generation: false,
                class_count: None,
                content_digest: None,
                page_count: None,
                ontology_digest: None,
                vocabulary_version: None,
                stale_after: None,
            },
        }
    }

    fn generation_manifest_path(&self) -> PathBuf {
        self.data_dir.join(".generation.json")
    }
}

#[async_trait]
impl GenerationStore for MirrorStore {
    fn current(&self) -> Generation {
        self.build_manifest()
            .or_else(|| self.generation_marker())
            .unwrap_or_else(|| self.scaffold_index_stamp())
    }

    async fn verify_atomicity(&self) -> Result<(), LoomError> {
        // Only the commit marker carries per-artifact shas to re-verify. With
        // no marker there is nothing promoted to check — fail-open (Ok).
        let Some(gen) = self.generation_marker() else {
            return Ok(());
        };
        if gen.artifacts.is_empty() {
            return Ok(());
        }
        for art in &gen.artifacts {
            let path = self.data_dir.join(&art.name);
            let bytes = std::fs::read(&path)
                .map_err(|e| LoomError::GenerationDrift(format!("{}: {e}", path.display())))?;
            let got = hex_sha256(&bytes);
            if got != art.sha256 {
                return Err(LoomError::GenerationDrift(format!(
                    "{} sha256 mismatch: recorded {}, recomputed {got}",
                    art.name, art.sha256
                )));
            }
        }
        Ok(())
    }
}

fn str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(std::borrow::ToOwned::to_owned)
}

/// The `ontomark build` marker (C3) as a [`Generation`]. `id` is
/// `visionGraph@<sha>` and is the identity every surface reports; `commit` is
/// the same sha unqualified, kept separately because `corpusSha` admission
/// compares against the bare sha.
fn vault_build_generation(m: &Value, id: String) -> Generation {
    Generation {
        id: GenerationId(id),
        built_by: m
            .get("built_by")
            .and_then(|v| serde_json::from_value(v.clone()).ok()),
        source: GenerationSource::VaultBuild,
        generated_at: str_field(m, "generated_at"),
        commit_sha: str_field(m, "commit"),
        promoted_at: str_field(m, "promoted_at"),
        promoted_by: str_field(m, "promoted_by"),
        previous_generation: str_field(m, "previous_generation"),
        cluster_span_seconds: None,
        artifacts: parse_artifacts(m),
        verified_single_generation: true,
        class_count: usize_field(m, "class_count"),
        content_digest: str_field(m, "content_digest"),
        page_count: usize_field(m, "page_count"),
        ontology_digest: str_field(m, "ontology_digest"),
        vocabulary_version: m
            .get("vocabulary_version")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok()),
        stale_after: str_field(m, "stale_after"),
    }
}

fn usize_field(v: &Value, key: &str) -> Option<usize> {
    v.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
}

/// Parse the `.generation.json` `artifacts` collection in EITHER shape: the
/// ontomark build's list `[ {name, sha256, bytes} ]` or the mirror's map
/// `{ name: {sha256, bytes} }`. Both record the `.rvdb` sidecar alongside the
/// JSON indices, so re-hashing the result covers the HNSW artifact (§11.6).
fn parse_artifacts(m: &Value) -> Vec<ArtifactSha> {
    match m.get("artifacts") {
        Some(Value::Array(list)) => list
            .iter()
            .filter_map(|meta| {
                Some(ArtifactSha {
                    name: meta.get("name").and_then(Value::as_str)?.to_owned(),
                    sha256: meta.get("sha256").and_then(Value::as_str)?.to_owned(),
                    bytes: meta.get("bytes").and_then(Value::as_u64).unwrap_or(0),
                })
            })
            .collect(),
        Some(Value::Object(obj)) => obj
            .iter()
            .filter_map(|(name, meta)| {
                let sha256 = meta.get("sha256").and_then(Value::as_str)?.to_owned();
                let bytes = meta.get("bytes").and_then(Value::as_u64).unwrap_or(0);
                Some(ArtifactSha {
                    name: name.clone(),
                    sha256,
                    bytes,
                })
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Lower-case hex SHA-256 of `bytes`. Shared with the bundle activator so the
/// loaded-content digest and the marker verification cannot drift apart.
#[must_use]
pub fn hex_sha256(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

// --- strict reader (the reload transition) -----------------------------------

/// The `.generation.json` fields a C3 marker must carry once it has an `id`.
pub const C3_REQUIRED: [&str; 5] = [
    "commit",
    "content_digest",
    "class_count",
    "page_count",
    "vocabulary_version",
];

/// One artefact entry of a [`StrictMarker`], exactly as the marker states it.
///
/// `sha256` and `bytes` stay optional so that an entry that omits or
/// mistypes either is a hash/size mismatch at verification time rather than
/// being dropped, which is what `parse_artifacts` (the lenient server-side
/// reader) does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrictArtifact {
    /// Path relative to the data directory.
    pub name: String,
    /// The recorded sha256, if the marker gave a string.
    pub sha256: Option<String>,
    /// The recorded size, if the marker gave an unsigned integer.
    pub bytes: Option<u64>,
}

/// A commit marker accepted by [`parse_marker_strict`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrictMarker {
    /// The generation identity (`visionGraph@<sha>` or the legacy ISO stamp).
    pub generation: String,
    /// Every artefact the marker lists, in marker order.
    pub artifacts: Vec<StrictArtifact>,
    /// The marker's declared `content_digest` (C3 only): the build's digest of
    /// the published content, not of the serving artefacts, so it is carried
    /// and never compared to the artefact digest.
    pub declared_content_digest: Option<String>,
}

/// Parse a `.generation.json` value in either shape, refusing anything the
/// lenient server-side reader would tolerate.
///
/// The shape dispatch is the one [`MirrorStore`] uses: a non-empty string `id`
/// means a C3 marker, anything else is read as the legacy mirror marker. What
/// differs is strictness. A C3 marker must carry all of [`C3_REQUIRED`]:
/// non-empty string commit and content digest, unsigned class/page counts and
/// a vocabulary version that fits a `u32`. Its id must equal
/// `visionGraph@<commit>`, and its artefact list needs one unique string `name`
/// per entry. A legacy marker needs a non-empty `generation` and an artefact map.
/// Dirty C3 source state is refused; historical C3 markers that omitted `dirty`
/// retain compatibility, but a present value must be `false`.
///
/// # Errors
/// A human-readable refusal naming the first rule the marker breaks.
pub fn parse_marker_strict(m: &Value) -> Result<StrictMarker, String> {
    let artifacts = m.get("artifacts");
    if let Some(id) = str_field(m, "id").filter(|id| !id.is_empty()) {
        if !matches!(m.get("dirty"), None | Some(Value::Bool(false))) {
            return Err("dirty or mistyped build state cannot be activated".to_owned());
        }
        let commit = str_field(m, "commit").filter(|s| !s.is_empty());
        let content_digest = str_field(m, "content_digest").filter(|s| !s.is_empty());
        let vocabulary_version = m
            .get("vocabulary_version")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok());
        let (Some(commit), Some(content_digest), Some(_), Some(_), Some(_)) = (
            commit,
            content_digest,
            usize_field(m, "class_count"),
            usize_field(m, "page_count"),
            vocabulary_version,
        ) else {
            return Err(format!(
                "ontomark build marker missing or mistyped {}",
                C3_REQUIRED.join(", ")
            ));
        };
        if id != format!("visionGraph@{commit}") {
            return Err("generation id must be visionGraph@<commit>".to_owned());
        }
        let Some(Value::Array(list)) = artifacts else {
            return Err("ontomark build marker must list artifacts".to_owned());
        };
        let mut specs: Vec<StrictArtifact> = Vec::with_capacity(list.len());
        for spec in list {
            let name = spec
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !specs.iter().any(|s| s.name == *name))
                .ok_or("artifact entries need one unique name each")?;
            specs.push(strict_artifact(name, spec));
        }
        return Ok(StrictMarker {
            generation: id,
            artifacts: specs,
            declared_content_digest: Some(content_digest),
        });
    }
    let generation = str_field(m, "generation").filter(|g| !g.is_empty());
    match (generation, artifacts) {
        (Some(generation), Some(Value::Object(map))) => Ok(StrictMarker {
            generation,
            artifacts: map
                .iter()
                .map(|(name, spec)| strict_artifact(name, spec))
                .collect(),
            declared_content_digest: None,
        }),
        _ => Err("complete graph and semantic generation required".to_owned()),
    }
}

fn strict_artifact(name: &str, spec: &Value) -> StrictArtifact {
    StrictArtifact {
        name: name.to_owned(),
        sha256: str_field(spec, "sha256"),
        bytes: spec.get("bytes").and_then(Value::as_u64),
    }
}

#[cfg(test)]
mod provenance_contract_tests {
    use super::*;
    #[test]
    fn bundle_builder_is_preserved_but_never_inferred_for_legacy_markers() {
        let mut marker =
            serde_json::json!({"built_by":{"name":"ontomark-compile","version":"0.9.0"}});
        let generation = vault_build_generation(&marker, "visionGraph@test".into());
        assert_eq!(generation.built_by.unwrap().name, "ontomark-compile");
        marker.as_object_mut().unwrap().remove("built_by");
        assert!(vault_build_generation(&marker, "visionGraph@test".into())
            .built_by
            .is_none());
    }
}
