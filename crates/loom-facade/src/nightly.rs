//! What the nightly promotion refused, as far as this service can tell.
//!
//! When the nightly will not build the corpus's newest revision (its ontomark
//! release is not in `deploy/ontomark-allowed.txt`, say) it keeps the installed
//! generation, so nothing here looks wrong. It therefore leaves a small record
//! beside the bundles it retains, a directory this service already reads
//! (`LOOM_RETAINED_BUNDLES_DIR`), and removes it at the next run that refuses
//! nothing: `{"refusals":<consecutive refused runs>,"code":"<which>"}`.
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
        let unknown = |reason| Self {
            refused: None,
            refusals: None,
            reason: Some(reason),
        };
        let Some(dir) = config.retained_bundles_dir.as_deref().map(Path::new) else {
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
        let file = match std::fs::File::open(dir.join(STATUS_FILE)) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Self {
                    refused: Some(false),
                    refusals: Some(0),
                    reason: None,
                }
            }
            Err(_) => return unknown(UNREADABLE),
        };
        let mut text = String::new();
        let read = file.take(MAX_BYTES).read_to_string(&mut text);
        match (read, serde_json::from_str::<Record>(&text)) {
            (Ok(_), Ok(record)) => Self {
                refused: Some(true),
                refusals: Some(record.refusals),
                reason: Some(sentence(&record.code)),
            },
            _ => unknown(UNREADABLE),
        }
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
