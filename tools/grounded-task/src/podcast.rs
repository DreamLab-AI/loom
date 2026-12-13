use super::*;
use std::collections::HashSet;

#[derive(Deserialize)]
struct Episode {
    #[serde(rename = "episode-url")]
    url: String,
    #[serde(rename = "episode-date")]
    date: String,
}
fn directory(root: &Path, name: &str) -> Result<PathBuf> {
    let path = root.join(name);
    ensure!(
        path.symlink_metadata()?.is_dir(),
        "expected directory {name}"
    );
    Ok(path)
}
fn mentions(s: &str, label: &str) -> bool {
    let s = s.to_lowercase();
    let label = label.to_lowercase();
    s.match_indices(&label).any(|(i, _)| {
        !s[..i].ends_with(char::is_alphanumeric)
            && !s[i + label.len()..].starts_with(char::is_alphanumeric)
    })
}
// Match only transcript text. A lexical overlap is a lead for review.
fn passage(text: &str, q: &Query, claim: &str) -> Option<(usize, String, usize)> {
    let lower = claim.to_lowercase();
    let terms: HashSet<_> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() > 3)
        .collect();
    let mut best = None;
    let mut score = 0;
    let mut lines = text.lines().enumerate();
    lines.find(|(_, l)| l.trim() == "## Transcript")?;
    for (i, line) in lines {
        if !mentions(line, &q.concept) {
            continue;
        }
        let words: Vec<_> = line.split_whitespace().collect();
        let width = q.concept.split_whitespace().count();
        for (pos, _) in words
            .windows(width)
            .enumerate()
            .filter(|(_, w)| mentions(&w.join(" "), &q.concept))
        {
            let excerpt =
                words[pos.saturating_sub(24)..(pos + width + 24).min(words.len())].join(" ");
            let snippet = excerpt.to_lowercase();
            let found: HashSet<_> = snippet.split(|c: char| !c.is_alphanumeric()).collect();
            let overlap = terms.intersection(&found).count();
            if best.is_none() || overlap > score {
                score = overlap;
                best = Some((i + 1, excerpt, score));
            }
        }
    }
    best
}
impl Graph {
    pub(super) fn podcasts(
        &mut self,
        root: &Path,
        q: &Query,
        at: chrono::DateTime<chrono::Utc>,
    ) -> Result<()> {
        let ledgers = directory(&directory(root, "working")?, "podcast-evidence")?;
        let transcripts = directory(root, "transcripts")?;
        let mut files = fs::read_dir(ledgers)?
            .map(|x| x.map(|e| e.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        files.sort();
        let mut pages = HashSet::new();
        for file in files
            .iter()
            .filter(|f| f.extension().is_some_and(|s| s == "md"))
        {
            let name = file
                .file_name()
                .and_then(|x| x.to_str())
                .context("invalid ledger name")?;
            let key = format!("working/podcast-evidence/{name}");
            let data = self.load(&key, file, 2 << 20)?;
            let Some((page, header, body)) =
                memory::current(&data, "Episode", at).with_context(|| key.clone())?
            else {
                continue;
            };
            let ep: Episode = serde_yaml_ng::from_str(header)?;
            ensure!(
                pages.insert(page.page_resource.clone()),
                "duplicate episode identity"
            );
            let mut seen = HashSet::new();
            let mut hits = Vec::new();
            let framed = format!("\n{body}");
            for block in framed.split("\n- ").skip(1) {
                let claim = block.lines().next().context("empty assertion")?;
                let fp = block
                    .split_once("<!-- assertion-fp: ")
                    .and_then(|(_, s)| s.split_once(" -->"))
                    .context("missing assertion fingerprint")?
                    .0;
                ensure!(
                    fp.len() == 16 && fp.chars().all(|c| c.is_ascii_hexdigit()) && seen.insert(fp),
                    "invalid or repeated fingerprint in {name}"
                );
                if mentions(claim, &q.concept) && q.accepts(claim) {
                    hits.push((claim, fp));
                }
            }
            if hits.is_empty() {
                continue;
            }
            let source = format!("transcripts/{name}");
            let transcript = self.load(&source, &transcripts.join(name), 8 << 20)?;
            ensure!(
                !ep.url.is_empty()
                    && transcript
                        .lines()
                        .any(|l| l.trim().strip_prefix("- **YouTube**: ") == Some(&ep.url)),
                "recording mismatch in {name}"
            );
            for (claim, fp) in hits {
                let Some((line, excerpt, overlap)) = passage(&transcript, q, claim) else {
                    continue;
                };
                self.matches += 1;
                if self.cited >= q.limit {
                    break;
                }
                let episode = self.node(
                    "episode",
                    json!({
                        "ledger":key,"page":page.page_resource,"date":ep.date,"url":ep.url,
                        "transcript":source,"line":line,"excerpt":excerpt,
                        "shared_terms":overlap,"basis":"lexical candidate only"
                    }),
                    vec![0],
                );
                self.node(
                    "assertion",
                    json!({"locator":format!("fp:{fp}"),"text":claim}),
                    vec![episode],
                );
                self.cited += 1;
            }
        }
        Ok(())
    }
}
