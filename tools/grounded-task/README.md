# Private analytical tasks

Use this offline Rust CLI to find and count reported assertions about a named
concept, inspect snippets and recheck an answer against the original files.
It implements the private consumer in [ADR-140](../../docs/design/ADR-140-loom-v2-agent-drivable-grounding.md).
It has a separate Cargo workspace so the serving process needs no vault access.

## Run and inspect

From this directory, with a trusted local generation and the principal's own
vault, run the following commands. Keep private output outside both repositories.

```bash
cargo install --path . --locked
umask 077
out=$(mktemp -d)
inputs=(--ontology "$HOME/workspace/.ontology-release/current/ontology.jsonld"
        --vault "$HOME/workspace/visionGraph")
grounded-task "${inputs[@]}" run 'Agent Loop' --limit 20 > "$out/report.json"
grounded-task "${inputs[@]}" replay "$out/report.json"
printf '%s\n' "$out/report.json"
```

Open the file in VisionClaw under **Ontology → Query → Task evidence**.
Follow the count to an assertion, episode and concept. Clear the selection
when done. The file contains private text, source names and hashes. Do not
upload or commit it. Replay re-runs the query using the supplied roots and
compares the complete graph and SHA-256 read manifest. A match establishes
reproducibility against those files. Authenticity requires trusted inputs.

## Selection and limits

- Resolve one case-insensitive exact class or concept label in compact
  Ontomark JSON-LD with one ontology version IRI. Missing or ambiguous labels
  fail before the data scan. The version identifies this file's generation.
  A live server can be on a different generation.
- Scan private, approved, current Episode ledgers in filename order. Skip
  elevated pages. Check the recording URL against the transcript header.
  Require whole-label mentions in both assertion and transcript. An optional
  `--contains` filters assertion or record text by case-insensitive substring.
- Rank transcript windows around the label by distinct shared alphanumeric
  tokens longer than three bytes. Keep the first best match, line number,
  normalised whitespace and ledger fingerprint. This is a review aid.
  A paraphrase can be missed and unrelated passages can share terms.
- Count displayed rows only, up to 1–100 per run (default 20). Episodes
  precede external records. Duplicated reports can describe one event.
  `truncated` signals additional matches. An empty selection means
  `not_asserted` within this search. The tool makes no truth judgement.
- Input caps in MiB are 128 per ontology, 2 per ledger, 8 per transcript
  and 16 per records file. Report size is capped at 8 MiB. Use trusted
  local directories. The tool executes no supplied code and makes no
  network requests.

## Other datasets and documents

Pass `--records rows.csv` or `--records rows.json` alongside or instead of
`--vault`. Supply one record per observation or document passage. JSON takes
an array of objects with the same three string fields as this CSV example.

```csv
concept,source,text
https://narrativegoldmine.com/class/agent-loop,design.pdf#page=7,The experiment stopped after three iterations.
```

Only exact expanded IRIs match. The caller reviews bindings and owns the
source locator. No URL or document path in a record is followed.

## Reviewed reuse

A private approved Procedure can contain one data-only block.

````markdown
```grounded-task
{"concept":"Agent Loop","contains":"","limit":20}
```
````

After review, keep the SHA-256 digest of the whole page independently.
Add `--procedure "$page" --sha256 "$reviewed_digest"` before `reuse` or
`replay "$report"`. Use `reuse` instead of `run` to execute the reviewed
query. A digest checks integrity. The vault's review process supplies
authority. Current recall honours inclusive valid-from, exclusive valid-to
and UTC midnight for dates. The tool cannot approve or promote pages.

## Verification and initial comparison

Run `cargo test --locked` and `cargo clippy --locked --all-targets -- -D warnings`.
On 2026-12-13 the local release build used generation
`sha256-12-103d1ad19a7b` and 188 ledgers. Each query ran once at limit 20.
The comparison used the live Loom /loom/search endpoint with the same label
and limit. Search returned the target IRI in each case.

| Label | Search hits | Search ms | Displayed assertions | Truncated | Task ms |
|---|---:|---:|---:|---|---:|
| Anthropic | 12 | 142 | 20 | yes | 354 |
| Productivity | 19 | 124 | 20 | yes | 270 |
| Agent Loop | 1 | 143 | 4 | no | 309 |

Search times include curl and LAN access. Task times include process startup,
local parsing and serialisation. The outputs answer different questions.
All three reports replayed. All 44 locators and excerpts matched their ledger
and transcript line. No model tokens were used. These checks measure location
and reproducibility only. Factual accuracy and unsupported claim rates need
independently reviewed answers.
