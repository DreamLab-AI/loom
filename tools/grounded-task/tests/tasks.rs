use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, process::Command};
use tempfile::TempDir;
const HEADER: &str = "---\ntype: Episode\nstatus: approved\nvisibility: private\npage_resource: urn:visionflow:page:1\n";
const LEDGER: &str = "working/podcast-evidence/test.md";
const BODY: &str = "episode-url: test\nepisode-date: 2026-01-01\n---\n- Testing rust\n  <!-- assertion-fp: 0123456789abcdef -->\n";
fn fixture() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    fs::create_dir_all(p.join("working/podcast-evidence")).unwrap();
    fs::create_dir(p.join("transcripts")).unwrap();
    fs::write(
        p.join("ontology"),
        json!({"@graph":[
 {"instanceOf":"owl:Ontology","owl:versionIRI":{"@id":"v1"}},
 {"instanceOf":"owl:Class","@id":"urn:test","rdfs:label":{"@value":"Testing"}}]})
        .to_string(),
    )
    .unwrap();
    fs::write(p.join(LEDGER), format!("{HEADER}{BODY}")).unwrap();
    fs::write(
        p.join("transcripts/test.md"),
        "- **YouTube**: test\n## Transcript\nTesting things\nTesting Rust",
    )
    .unwrap();
    dir
}
fn task(dir: &TempDir, args: &[&str], ok: bool) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_grounded-task"))
        .current_dir(dir.path())
        .args(["--ontology", "ontology", "--vault", "."])
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        out.status.success(),
        ok,
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    if ok && !args.contains(&"replay") {
        serde_json::from_slice(&out.stdout).unwrap()
    } else {
        Value::Null
    }
}
#[test]
fn trace_and_replay() {
    let d = fixture();
    let mut report = task(&d, &["run", "Testing"], true);
    assert_eq!(report["nodes"][1]["detail"]["line"], 4);
    assert_eq!(
        report["nodes"][2]["detail"]["locator"],
        "fp:0123456789abcdef"
    );
    let p = d.path().join("report");
    fs::write(&p, report.to_string()).unwrap();
    task(&d, &["replay", "report"], true);
    report["nodes"][2]["inputs"] = json!([2]);
    fs::write(&p, report.to_string()).unwrap();
    task(&d, &["replay", "report"], false);
    report["nodes"][2]["inputs"] = json!([1]);
    fs::write(&p, report.to_string()).unwrap();
    fs::write(
        d.path().join("transcripts/test.md"),
        "- **YouTube**: test\n## Transcript\nTesting Rust",
    )
    .unwrap();
    task(&d, &["replay", "report"], false);
}
#[test]
fn current_recall() {
    let d = fixture();
    for header in [
        HEADER.replace("approved", "draft"),
        HEADER.replace("private", "shared"),
        format!("{HEADER}valid-to: 2000-01-01\n"),
        format!("{HEADER}valid-from: 2999-01-01\n"),
        format!("{HEADER}promotion-status: elevated\n"),
    ] {
        fs::write(d.path().join(LEDGER), format!("{header}{BODY}")).unwrap();
        let report = task(&d, &["run", "Testing"], true);
        assert_eq!(report["nodes"][2]["detail"]["result"], "not_asserted");
        assert!(report["reads"].get("transcripts/test.md").is_none());
    }
}
#[test]
fn fail_closed() {
    let d = fixture();
    task(&d, &["run", "unknown"], false);
    task(&d, &["run", "Testing", "--limit", "101"], false);
    for broken in [BODY.replace("test", "other"), BODY.replace("123", "bad!")] {
        fs::write(d.path().join(LEDGER), format!("{HEADER}{broken}")).unwrap();
        task(&d, &["run", "Testing"], false);
    }
}
#[test]
fn mapped_records() {
    let d = fixture();
    for (name, data) in [
        (
            "rows.csv",
            "concept,source,text\nurn:test,doc,word\nurn:else,doc,word",
        ),
        (
            "rows.json",
            r#"[{"concept":"urn:test","source":"doc","text":"word"}]"#,
        ),
    ] {
        fs::write(d.path().join(name), data).unwrap();
        let report = task(
            &d,
            &["--records", name, "run", "Testing", "--contains", "word"],
            true,
        );
        assert_eq!(report["nodes"][1]["kind"], "record");
        assert_eq!(report["nodes"][2]["detail"]["value"], 1);
        let limited = task(
            &d,
            &["--records", name, "run", "Testing", "--limit", "1"],
            true,
        );
        assert_eq!(limited["nodes"][3]["detail"]["truncated"], true);
    }
}
#[test]
fn procedure_review() {
    let d = fixture();
    let page = format!(
        "{}---\n```grounded-task\n{{\"concept\":\"Testing\",\"contains\":\"\",\"limit\":2}}\n```",
        HEADER.replace("Episode", "Procedure")
    );
    let digest = format!("{:x}", Sha256::digest(&page));
    let args = ["--procedure", "recipe", "--sha256", &digest, "reuse"];
    fs::write(d.path().join("recipe"), &page).unwrap();
    let report = task(&d, &args, true);
    fs::write(d.path().join("report"), report.to_string()).unwrap();
    task(
        &d,
        &[
            "--procedure",
            "recipe",
            "--sha256",
            &digest,
            "replay",
            "report",
        ],
        true,
    );
    let draft = page.replace("approved", "draft");
    fs::write(d.path().join("recipe"), &draft).unwrap();
    task(&d, &args, false);
    task(
        &d,
        &[
            "--procedure",
            "recipe",
            "--sha256",
            &format!("{:x}", Sha256::digest(&draft)),
            "reuse",
        ],
        false,
    );
}
