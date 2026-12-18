//! `ScaffoldIndex` — the inverted title-word index, ported 1:1 from Python's
//! `ScaffoldIndex.__init__`, plus the shared tokenisers (`slugify`,
//! `_ref_to_slug`, `_WORD_RE`, `_SLUG_RE`) and the char-precise text helpers
//! (`_est_tokens`, `_truncate`). All string arithmetic is over Unicode code
//! points (Python `str` semantics), never bytes.

use std::collections::HashSet;
use std::sync::OnceLock;

use indexmap::IndexMap;
use loom_domain::{Attestation, AttestedComputation, Mapping};
use regex::Regex;

/// The producer's scaffold class contract, bound to Loom's governance types.
/// Optional legacy fields retain their defaults without inventing trust.
pub type ClassEntry =
    ontomark_compile::bundle::ClassEntry<Attestation, Mapping, AttestedComputation>;

/// The producer's scaffold-v1 envelope in insertion order (ADR-142).
///
/// ```
/// use loom_scaffold::index::RawIndex;
/// let index: RawIndex = serde_json::from_str(r#"{"classes":{"a":{"t":"A"}}}"#)?;
/// assert_eq!(index.classes["a"].t.as_deref(), Some("A"));
/// assert!(index.classes["a"].verified.is_empty());
/// # Ok::<(), serde_json::Error>(())
/// ```
pub type RawIndex =
    ontomark_compile::bundle::ScaffoldIndex<Attestation, Mapping, AttestedComputation>;

/// In-memory scaffold index with an inverted title-word index. Load is
/// O(index size); `match_` touches only inverted-surfaced classes plus one
/// slug-substring pass.
#[derive(Debug)]
pub struct ScaffoldIndex {
    pub generated: String,
    /// slug -> class entry, INSERTION-ORDERED (Python dict order; `by_title`
    /// first-wins and the `slugs` scan both depend on it).
    pub classes: IndexMap<String, ClassEntry>,
    /// slugified-title -> slug (exact title lookup; first insertion wins).
    by_title: IndexMap<String, String>,
    /// title word -> set of slugs (inverted index).
    inverted: IndexMap<String, HashSet<String>>,
    /// slug -> number of title words (>=1), for overlap normalisation.
    title_len: IndexMap<String, usize>,
    /// slug list in insertion order (the substring scan iterates this).
    slugs: Vec<String>,
    /// slugified-alias -> slug, for aliases matched without regard to case.
    /// Never holds a key that is a class slug or a slugified title: a class's
    /// own name outranks another class's alias.
    by_alias: IndexMap<String, String>,
    /// exact alias text -> slug, for short all-capitals aliases, which match
    /// only as written (`IT` is not the word "it").
    by_cased_alias: IndexMap<String, String>,
    /// Aliases the producer listed that can never match: see
    /// [`ScaffoldIndex::aliases_skipped`].
    aliases_skipped: usize,
}

/// The scaffold-v1 key a producer lists a class's aliases under. Read from
/// [`ClassEntry::extensions`], which is where a key the pinned producer crate
/// does not type arrives.
pub const ALIAS_KEY: &str = "al";

/// The longest alias, in characters, that is treated as an acronym.
pub const CASED_ALIAS_MAX_CHARS: usize = 5;

/// The shortest one-word alias matched without regard to case. Shorter ones
/// (`go`, `act`) are ordinary words far more often than they are names.
pub const MIN_ONE_WORD_ALIAS_CHARS: usize = 4;

/// A class's aliases, in producer order. Absent, empty and non-string entries
/// yield nothing.
fn aliases_of(entry: &ClassEntry) -> impl Iterator<Item = &str> {
    entry
        .extensions
        .get(ALIAS_KEY)
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|a| !a.is_empty())
}

/// Whether an alias matches only as written: one token of two to
/// [`CASED_ALIAS_MAX_CHARS`] ASCII letters or digits with a capital and no
/// lowercase letter. `IT`, `K8S` and `LLM` qualify; `LoRa`, `it` and `K` do not.
fn is_cased_alias(alias: &str) -> bool {
    let n = alias.chars().count();
    (2..=CASED_ALIAS_MAX_CHARS).contains(&n)
        && alias.chars().all(|c| c.is_ascii_alphanumeric())
        && alias.chars().any(|c| c.is_ascii_uppercase())
        && !alias.chars().any(|c| c.is_ascii_lowercase())
}

/// Every `[A-Za-z0-9]+` run of `s`, case preserved: the tokens a cased alias
/// is compared with.
#[must_use]
pub fn find_cased_words(s: &str) -> Vec<&str> {
    s.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect()
}

// --- shared regexes (compiled once) -----------------------------------------

fn word_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[a-z0-9]+").unwrap())
}

fn slug_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[^a-z0-9]+").unwrap())
}

fn slug_full_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z0-9-]+$").unwrap())
}

/// `_WORD_RE.findall(s.lower())` — lowercase, then every `[a-z0-9]+` run.
#[must_use]
pub fn find_words(s: &str) -> Vec<String> {
    let lower = s.to_lowercase();
    word_re()
        .find_iter(&lower)
        .map(|m| m.as_str().to_owned())
        .collect()
}

/// Kebab-case slug, identical to the index build rule:
/// `_SLUG_RE.sub("-", s.lower()).strip("-")`.
#[must_use]
pub fn slugify(s: &str) -> String {
    let lower = s.to_lowercase();
    let replaced = slug_re().replace_all(&lower, "-");
    replaced.trim_matches('-').to_owned()
}

/// Map a slug or `urn:ngm:class:<slug>` IRI to its slug (`_ref_to_slug`).
#[must_use]
pub fn ref_to_slug(reference: &str) -> String {
    let tail = if reference.contains(':') {
        reference.rsplit(':').next().unwrap_or(reference)
    } else {
        reference
    };
    if slug_full_re().is_match(tail) {
        tail.to_owned()
    } else {
        slugify(tail)
    }
}

/// Cheap token estimate: `(char_count + 3) // 4` (Python `len` is code points).
#[must_use]
pub fn est_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

/// `_truncate` — code-point-precise. Prefer a sentence boundary, then a word
/// boundary; append `…` only on the word/hard-cut branch (never the sentence
/// branch), exactly as Python.
#[must_use]
pub fn truncate(text: &str, limit: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= limit {
        return text.to_owned();
    }
    let cut = &chars[..limit];
    let half = limit / 2;

    // rfind(". ") over the cut slice → char index of the '.'.
    if let Some(dot) = rfind_seq(cut, &['.', ' ']) {
        if dot >= half {
            return cut[..=dot].iter().collect();
        }
    }
    // rfind(" ") → char index of the last space.
    let mut end = limit;
    if let Some(space) = rfind_char(cut, ' ') {
        if space >= half {
            end = space;
        }
    }
    let mut out: String = cut[..end].iter().collect();
    // Python str.rstrip() strips all trailing Unicode whitespace.
    let keep = out.trim_end().len();
    out.truncate(keep);
    out.push('…');
    out
}

fn rfind_char(hay: &[char], needle: char) -> Option<usize> {
    hay.iter().rposition(|&c| c == needle)
}

fn rfind_seq(hay: &[char], needle: &[char]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    let last = hay.len() - needle.len();
    (0..=last)
        .rev()
        .find(|&i| &hay[i..i + needle.len()] == needle)
}

impl ScaffoldIndex {
    /// Build from a parsed `RawIndex`. Rejects any version != 1 (Python raises).
    pub fn from_raw(raw: RawIndex) -> Result<Self, String> {
        if raw.version != Some(1) {
            return Err(format!(
                "unsupported scaffold-index version: {:?}",
                raw.version
            ));
        }
        let classes = raw.classes;
        let mut by_title: IndexMap<String, String> = IndexMap::new();
        let mut inverted: IndexMap<String, HashSet<String>> = IndexMap::new();
        let mut title_len: IndexMap<String, usize> = IndexMap::new();
        let slugs: Vec<String> = classes.keys().cloned().collect();

        for (slug, entry) in &classes {
            let title = entry
                .t
                .clone()
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| slug.clone());
            // setdefault: first insertion wins.
            by_title
                .entry(slugify(&title))
                .or_insert_with(|| slug.clone());
            let words = find_words(&title);
            title_len.insert(slug.clone(), words.len().max(1));
            for w in words {
                inverted.entry(w).or_default().insert(slug.clone());
            }
        }

        // Aliases, in a second pass so that every title is already claimed. An
        // alias never displaces a title or a slug, and among aliases the first
        // class in index order wins — the vault forbids the collision, so this
        // only decides what a malformed corpus does, deterministically.
        let mut by_alias: IndexMap<String, String> = IndexMap::new();
        let mut by_cased_alias: IndexMap<String, String> = IndexMap::new();
        let mut aliases_skipped = 0usize;
        for (slug, entry) in &classes {
            for alias in aliases_of(entry) {
                if is_cased_alias(alias) {
                    // One ASCII token, so its lower case is its slug. Skipped
                    // when that is a class name (step 1 of the matcher already
                    // credits it) or when the acronym is already held.
                    let lower = alias.to_ascii_lowercase();
                    if by_title.contains_key(&lower)
                        || classes.contains_key(&lower)
                        || by_cased_alias.contains_key(alias)
                    {
                        aliases_skipped += 1;
                    } else {
                        by_cased_alias.insert(alias.to_owned(), slug.clone());
                    }
                    continue;
                }
                let key = slugify(alias);
                let words = key.split('-').count();
                // Unmatchable or unsafe: nothing left after slugging (a
                // non-ASCII alias), a short single word, or a phrase longer
                // than the matcher's longest n-gram.
                let too_short = words == 1 && key.chars().count() < MIN_ONE_WORD_ALIAS_CHARS;
                if key.is_empty() || too_short || words > crate::tuning::MAX_NGRAM {
                    aliases_skipped += 1;
                    continue;
                }
                // A class name, or an alias already held (by an earlier class
                // or by this one under another spelling): slugging can collide
                // where the vault's raw comparison did not ("Node.js",
                // "node-js").
                if by_title.contains_key(&key)
                    || classes.contains_key(&key)
                    || by_alias.contains_key(&key)
                {
                    aliases_skipped += 1;
                    continue;
                }
                by_alias.insert(key, slug.clone());
            }
        }

        Ok(Self {
            generated: raw.generated,
            classes,
            by_title,
            inverted,
            title_len,
            slugs,
            by_alias,
            by_cased_alias,
            aliases_skipped,
        })
    }

    /// Parse from a JSON string (scaffold-index.json OR the golden fixture.json).
    pub fn from_json_str(s: &str) -> Result<Self, String> {
        let raw: RawIndex = serde_json::from_str(s).map_err(|e| e.to_string())?;
        Self::from_raw(raw)
    }

    // -- accessors used by the matcher/serialiser -----------------------------

    #[must_use]
    pub fn by_title(&self, key: &str) -> Option<&str> {
        self.by_title.get(key).map(String::as_str)
    }

    /// The class a slugified n-gram names by alias, when it is not itself a
    /// title or a slug.
    #[must_use]
    pub fn by_alias(&self, key: &str) -> Option<&str> {
        self.by_alias.get(key).map(String::as_str)
    }

    /// The class a token names by an acronym alias, compared as written.
    #[must_use]
    pub fn by_cased_alias(&self, token: &str) -> Option<&str> {
        self.by_cased_alias.get(token).map(String::as_str)
    }

    /// Whether the index carries any alias at all. False for every index built
    /// before the producer listed them, where matching is unchanged.
    #[must_use]
    pub fn has_aliases(&self) -> bool {
        !self.by_alias.is_empty() || !self.by_cased_alias.is_empty()
    }

    /// Aliases the producer listed that this index does not hold: empty
    /// after slugging, a single word under [`MIN_ONE_WORD_ALIAS_CHARS`], longer
    /// than the matcher's longest n-gram, equal to a class name (its own
    /// class's included, which the title already matches), or a repeat of an
    /// alias already held. Every listed alias is either held or counted here,
    /// so `alias_count() + aliases_skipped()` is the number listed.
    ///
    /// A mixed-case short form such as `K8s` falls under the short-word rule
    /// and is skipped; only the all-capitals spelling `K8S` is an acronym.
    #[must_use]
    pub fn aliases_skipped(&self) -> usize {
        self.aliases_skipped
    }

    /// How many aliases are matchable, counting both kinds.
    #[must_use]
    pub fn alias_count(&self) -> usize {
        self.by_alias.len() + self.by_cased_alias.len()
    }

    #[must_use]
    pub fn inverted(&self, word: &str) -> Option<&HashSet<String>> {
        self.inverted.get(word)
    }

    #[must_use]
    pub fn title_len(&self, slug: &str) -> usize {
        self.title_len.get(slug).copied().unwrap_or(1)
    }

    #[must_use]
    pub fn slugs(&self) -> &[String] {
        &self.slugs
    }

    #[must_use]
    pub fn contains(&self, slug: &str) -> bool {
        self.classes.contains_key(slug)
    }

    #[must_use]
    pub fn get(&self, slug: &str) -> Option<&ClassEntry> {
        self.classes.get(slug)
    }

    /// `title_of`: the class title, else the slug itself (for off-index refs).
    #[must_use]
    pub fn title_of(&self, slug: &str) -> String {
        match self.classes.get(slug) {
            Some(e) => {
                e.t.clone()
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| slug.to_owned())
            }
            None => slug.to_owned(),
        }
    }

    #[must_use]
    pub fn class_count(&self) -> usize {
        self.classes.len()
    }
}
