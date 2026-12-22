//! The ontology producer this Loom is built against, and how far its
//! conformance with ontomark's adversarial fixture is actually checked.
//!
//! The Loom serves what `ontomark build` writes, so whether it can leak a
//! private page depends on two ontomarks: the CLI that built the bundle (the
//! nightly takes the one visionGraph's own publish workflow pins, if the Loom's
//! `deploy/ontomark-allowed.txt` lists it, and `deploy/ontomark-release.env` when
//! that workflow names none) and the `ontomark-compile` crate in the workspace
//! manifest (which reads it). Its test against ontomark's adversarial fixture
//! (`tests/ontomark_adversarial_bundle.rs`) can only be as strong as that pin:
//! `no_read_path_exports_a_private_name` is ignored while the pinned release
//! publishes a source locator naming a private page, and the vendored fixture
//! is the copy from before ontomark's fail-closed visibility ruling. The test
//! after it pins that leak: the Loom serves such a locator over SPARQL today.
//!
//! `GET /health` reports all of this in `producer` ([`ProducerStatus`]) and
//! the service warns at start-up while the private-name test is not active, so
//! the gap cannot go unnoticed. The constants here are held to the test file
//! by that test file's own checks: changing the `#[ignore]` without changing
//! [`PRIVATE_NAME_CONFORMANCE_ACTIVE`] (or the vendored manifest without
//! [`VENDORED_ADVERSARIAL_MANIFEST_SHA256`]) fails the build's tests.
//!
//! What to do at the next ontomark release is in
//! `docs/published-generation-reload.md` ("When ontomark releases").

/// `deploy/ontomark-release.env`, compiled in so `/health` names the release this
/// build falls back to. It is not a record of what built the served bundle: that
/// is `generation.built_by`.
const RELEASE_ENV: &str = include_str!("../../../deploy/ontomark-release.env");

/// The `ontomark-compile` version the workspace manifest pins (the crate that
/// reads the bundle). Kept equal to `Cargo.toml` by
/// `tests/ontomark_adversarial_bundle.rs`.
pub const ONTOMARK_COMPILE_PIN: &str = "0.16.0";

/// Whether `no_read_path_exports_a_private_name` runs (is not `#[ignore]`d)
/// for the pinned producer. `false` while the pin is 0.16.0, which publishes
/// a source locator naming a private page as written; the Loom then serves it
/// wherever the source's address loads.
pub const PRIVATE_NAME_CONFORMANCE_ACTIVE: bool = false;

/// sha256 of the vendored fixture's `SHA256SUMS`
/// (`tests/fixtures/ontomark-adversarial`): an early copy, from before the
/// fail-closed visibility ruling of 20 December 2026.
pub const VENDORED_ADVERSARIAL_MANIFEST_SHA256: &str =
    "cf8dba8c5ab0c0c584862f2719436f233e086cb3cc0af20134da1d01c76a112f";

/// What `/health` reports as `producer`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProducerStatus {
    /// `ONTOMARK_RELEASE_TAG` from `deploy/ontomark-release.env` as it was when
    /// this binary was built: the CLI the nightly uses when visionGraph's
    /// workflow names none. The release that built the served bundle is in
    /// `generation.built_by`. `None` if the file names none.
    pub ontomark_release: Option<String>,
    /// [`ONTOMARK_COMPILE_PIN`].
    pub ontomark_compile: String,
    /// [`VENDORED_ADVERSARIAL_MANIFEST_SHA256`].
    pub adversarial_fixture_manifest_sha256: String,
    /// [`PRIVATE_NAME_CONFORMANCE_ACTIVE`].
    pub private_name_conformance_active: bool,
    /// Why the private-name test is not active, when it is not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// The value of `key=` in a `KEY=value` env file, ignoring comments.
fn env_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#'))
        .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

/// The warning `/health` and the start-up log give while the private-name
/// conformance test does not run.
fn inactive_warning(release: Option<&str>) -> String {
    format!(
        "the private-name conformance test (no_read_path_exports_a_private_name) is not \
         active for the pinned producer (ontomark {}, ontomark-compile {ONTOMARK_COMPILE_PIN}): \
         that release publishes a source locator naming a private page (vc:sourceLocator), \
         and the vendored adversarial fixture predates ontomark's fail-closed visibility \
         ruling; re-vendor the fixture and remove the #[ignore] at the next ontomark release",
        release.unwrap_or("release unknown")
    )
}

impl ProducerStatus {
    /// The status of this build.
    #[must_use]
    pub fn current() -> Self {
        let release = env_value(RELEASE_ENV, "ONTOMARK_RELEASE_TAG");
        Self {
            ontomark_release: release.map(str::to_owned),
            ontomark_compile: ONTOMARK_COMPILE_PIN.to_owned(),
            adversarial_fixture_manifest_sha256: VENDORED_ADVERSARIAL_MANIFEST_SHA256.to_owned(),
            private_name_conformance_active: PRIVATE_NAME_CONFORMANCE_ACTIVE,
            warning: (!PRIVATE_NAME_CONFORMANCE_ACTIVE).then(|| inactive_warning(release)),
        }
    }
}

/// Warn at start-up when the private-name conformance test is not active for
/// the pinned producer.
pub fn warn_if_unchecked() {
    let status = ProducerStatus::current();
    if let Some(warning) = &status.warning {
        tracing::warn!(
            ontomark_release = ?status.ontomark_release,
            ontomark_compile = %status.ontomark_compile,
            "{warning}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_release_tag_is_read_from_the_env_file() {
        assert_eq!(
            env_value(
                "# c\nONTOMARK_RELEASE_TAG=v0.16.0\nX=y\n",
                "ONTOMARK_RELEASE_TAG"
            ),
            Some("v0.16.0")
        );
        assert_eq!(
            env_value("ONTOMARK_RELEASE_TAGX=1\n", "ONTOMARK_RELEASE_TAG"),
            None
        );
        assert_eq!(
            env_value("ONTOMARK_RELEASE_TAG=\n", "ONTOMARK_RELEASE_TAG"),
            None
        );
        assert_eq!(
            ProducerStatus::current().ontomark_release.as_deref(),
            env_value(RELEASE_ENV, "ONTOMARK_RELEASE_TAG")
        );
    }

    #[test]
    fn an_inactive_test_always_carries_a_warning() {
        let status = ProducerStatus::current();
        assert_eq!(
            status.warning.is_some(),
            !status.private_name_conformance_active
        );
    }
}
