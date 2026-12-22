//! The scaffold-index alias contract, pinned against bytes the pinned ontomark
//! release actually wrote.
//!
//! ontomark 0.16.0 lists a class's aliases under the key `al`, and
//! `ontomark-compile` does not type it: it reaches the Loom through
//! `ClassEntry::extensions`, where [`ALIAS_KEY`] reads it by name. The unit
//! tests in `src/index.rs` build their indexes by hand with the same constant,
//! so a rename upstream would pass them all. This test reads a fixture the
//! pinned CLI produced (see `fixtures/<release>/PROVENANCE`) and checks the
//! aliases the source vault declares, written here independently of any key
//! name. If ontomark renames or drops the key, the regenerated fixture yields
//! no aliases and this test fails.

use std::path::{Path, PathBuf};

use loom_scaffold::index::{slugify, ScaffoldIndex, ALIAS_KEY};

/// The release the fixture was produced by, which must be the CLI release the
/// nightly falls back to (`deploy/ontomark-release.env`).
const FIXTURE_RELEASE: &str = "v0.16.0";

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn fixture_dir() -> PathBuf {
    manifest_dir()
        .join("tests/fixtures")
        .join(format!("ontomark-{FIXTURE_RELEASE}-estate-small"))
}

fn fixture() -> String {
    let path = fixture_dir().join("scaffold-index.json");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn pinned_cli_tag() -> String {
    let env = manifest_dir().join("../../deploy/ontomark-release.env");
    std::fs::read_to_string(Path::new(&env))
        .unwrap_or_else(|e| panic!("{}: {e}", env.display()))
        .lines()
        .find_map(|l| l.trim().strip_prefix("ONTOMARK_RELEASE_TAG="))
        .map(|v| v.trim().trim_matches(['"', '\'']).to_owned())
        .expect("deploy/ontomark-release.env sets ONTOMARK_RELEASE_TAG")
}

/// Aliases declared in ontomark's `conformance/fixtures/estate-small` at
/// v0.16.0, by class slug: the producer's input, not its output.
const DECLARED: &[(&str, &[&str])] = &[
    ("3-d-animation", &["3DAnimation"]),
    ("3-d-asset", &["3DAsset"]),
    ("3-d-asset-standard", &["3DAssetStandard"]),
    ("3-d-content-generation", &["Generative 3D"]),
    ("3-d-content-pipeline", &["3DContentPipeline"]),
    ("3-d-design", &["3DDesign"]),
    (
        "3-d-gaussian-splatting",
        &["TELE-051-3d-gaussian-splatting"],
    ),
    ("3-d-scene-reconstruction", &["Scene Reconstruction"]),
    ("3d-modelling", &["3D Modeling", "Manual 3D Modeling"]),
    ("5-g", &["5G New Radio"]),
    ("5-g-network", &["5G Networks"]),
    ("fixture-public-child", &["Fixture Child"]),
];

#[test]
fn fixture_is_from_the_pinned_cli_release() {
    assert_eq!(
        pinned_cli_tag(),
        FIXTURE_RELEASE,
        "deploy/ontomark-release.env moved; regenerate {} with the new release (see its PROVENANCE)",
        fixture_dir().display()
    );
}

#[test]
fn the_producer_writes_aliases_under_the_key_the_loom_reads() {
    let raw: serde_json::Value = serde_json::from_str(&fixture()).unwrap();
    for (slug, aliases) in DECLARED {
        let entry = &raw["classes"][slug];
        assert!(entry.is_object(), "fixture has no class {slug}");
        assert_eq!(
            entry.get(ALIAS_KEY),
            Some(&serde_json::json!(aliases)),
            "class {slug}: the pinned ontomark did not list its aliases under {ALIAS_KEY:?}"
        );
    }
}

#[test]
fn every_declared_alias_reaches_the_loom() {
    let index = ScaffoldIndex::from_json_str(&fixture()).unwrap();
    assert!(
        index.has_aliases(),
        "no alias read from the producer's index"
    );
    let listed: usize = DECLARED.iter().map(|(_, a)| a.len()).sum();
    assert_eq!(
        index.alias_count() + index.aliases_skipped(),
        listed,
        "every alias the producer listed is either held or counted as skipped"
    );
    // Multi-word aliases are held under their slug and name their class.
    for (alias, slug) in [
        ("Generative 3D", "3-d-content-generation"),
        ("Scene Reconstruction", "3-d-scene-reconstruction"),
        ("Manual 3D Modeling", "3d-modelling"),
        ("5G New Radio", "5-g"),
        ("Fixture Child", "fixture-public-child"),
    ] {
        assert_eq!(
            index.by_alias(&slugify(alias)),
            Some(slug),
            "alias {alias:?} does not name {slug}"
        );
    }
}
