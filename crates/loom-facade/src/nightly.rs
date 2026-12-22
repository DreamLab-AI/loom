//! What the nightly promotion refused, as far as this service can tell.
//!
//! When the nightly will not build the corpus's newest revision (its ontomark
//! release is not in `deploy/ontomark-allowed.txt`, say) it keeps the installed
//! generation, so nothing here looks wrong. It therefore leaves a small record
//! beside the bundles it retains, a directory this service already reads
//! (`LOOM_RETAINED_BUNDLES_DIR`), and removes it at the next run that refuses
//! nothing: `{"refusals":<consecutive refused runs>,"code":"<which>"}`.
//!
//! Beside it, every run leaves `nightly-last-run.json`, whatever became of it:
//! `{"started_at":<Unix s>,"result":"<which>","ok_at":<Unix s or null>}`. Its age is
//! what tells a nightly that stopped running from a corpus with nothing new.
//!
//! The record carries no text from the corpus and none of it is repeated: a code
//! is answered with a sentence written here. The details are in the nightly's own
//! `last-failure` file and journal, on the host.

use std::io::Read as _;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::config::Config;

/// The record's file name inside `LOOM_RETAINED_BUNDLES_DIR`.
pub const STATUS_FILE: &str = "nightly-status.json";
/// The last run's file name there.
pub const LAST_RUN_FILE: &str = "nightly-last-run.json";
/// More than the nightly ever writes.
const MAX_BYTES: u64 = 4_096;

/// `nightly` in `GET /loom/generation`. `GET /health` has only
/// [`refused`](Self::refused), as `nightly_refused`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct NightlyStatus {
    /// Whether the last nightly that got as far as judging the corpus's newest
    /// revision refused it. `null` when this service cannot tell.
    pub refused: Option<bool>,
    /// How many nightlies in a row did. `null` when it cannot tell.
    pub refusals: Option<u32>,
    /// Why, or why it cannot tell: a fixed sentence. `null` when nothing was
    /// refused.
    pub reason: Option<&'static str>,
    /// The last run of the nightly. `null` when there is no record of one that can
    /// be read.
    pub last_run: Option<LastRun>,
}

/// [`NightlyStatus::last_run`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct LastRun {
    /// When it started, Unix seconds.
    pub started_at: u64,
    /// How long ago that was, by this service's clock.
    pub age_seconds: u64,
    /// How it ended: `installed`, `current` (nothing new), `refused`, `failed` or
    /// `locked` (another run was busy); `running` while it runs, or if it was killed.
    pub result: &'static str,
    /// When the last run that ended `installed` or `current` started. `null` when
    /// none has.
    pub ok_at: Option<u64>,
}

impl LastRun {
    fn read(dir: &Path) -> Option<Self> {
        #[derive(Deserialize)]
        struct Run {
            started_at: u64,
            result: String,
            ok_at: Option<u64>,
        }
        let run: Run = serde_json::from_str(&bounded(&dir.join(LAST_RUN_FILE)).ok()?).ok()?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Some(Self {
            started_at: run.started_at,
            age_seconds: now.saturating_sub(run.started_at),
            result: [
                "installed",
                "current",
                "refused",
                "failed",
                "locked",
                "running",
            ]
            .into_iter()
            .find(|known| *known == run.result)
            .unwrap_or("unknown"),
            ok_at: run.ok_at,
        })
    }
}

/// The start of a file the nightly wrote.
fn bounded(path: &Path) -> std::io::Result<String> {
    let mut text = String::new();
    std::fs::File::open(path)?
        .take(MAX_BYTES)
        .read_to_string(&mut text)?;
    Ok(text)
}

/// The nightly's record.
#[derive(Deserialize)]
struct Record {
    refusals: u32,
    code: String,
}

impl NightlyStatus {
    /// Read the record as it is now. The nightly runs while this service does, so
    /// it is read per request.
    #[must_use]
    pub fn read(config: &Config) -> Self {
        let dir = config.retained_bundles_dir.as_deref().map(Path::new);
        let last_run = dir.and_then(LastRun::read);
        let unknown = |reason| Self {
            refused: None,
            refusals: None,
            reason: Some(reason),
            last_run,
        };
        let Some(dir) = dir else {
            return unknown(
                "LOOM_RETAINED_BUNDLES_DIR is not set, so this service cannot see what the \
                 nightly promotion did",
            );
        };
        if !dir.is_dir() {
            return unknown(
                "the directory LOOM_RETAINED_BUNDLES_DIR names is not there, so this service \
                 cannot see what the nightly promotion did",
            );
        }
        let text = match bounded(&dir.join(STATUS_FILE)) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Self {
                    refused: Some(false),
                    refusals: Some(0),
                    reason: None,
                    last_run,
                }
            }
            Err(_) => return unknown(UNREADABLE),
        };
        serde_json::from_str::<Record>(&text).map_or_else(
            |_| unknown(UNREADABLE),
            |record| Self {
                refused: Some(true),
                refusals: Some(record.refusals),
                reason: Some(sentence(&record.code)),
                last_run,
            },
        )
    }
}

const UNREADABLE: &str = "the nightly promotion's record cannot be read";

/// The sentence for a code of `deploy/loom-nightly-promotion.sh`.
fn sentence(code: &str) -> &'static str {
    match code {
        "release_not_allowed" => {
            "the ontomark release the nightly was to use is not in \
             deploy/ontomark-allowed.txt; the installed generation stays until a reviewed change to the Loom adds it"
        }
        "pin_unusable" => {
            "the corpus's ontomark pin is malformed, has no checksum or names another release \
             repository; the installed generation stays until the corpus corrects it"
        }
        "download_mismatch" => {
            "the ontomark that was downloaded is not the one the allowed checksum names; the \
             installed generation stays"
        }
        "profile_link" => {
            "the corpus revision reaches its build profile through a symbolic link; the \
             installed generation stays until the corpus holds the file itself"
        }
        _ => {
            "the nightly promotion refused the corpus's newest revision; its last-failure file \
             says why"
        }
    }
}
