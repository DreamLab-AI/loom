//! Caller tokens (`LOOM_AUTH_TOKENS_FILE`) — docs/auth-and-signed-attest.md.
//!
//! 1. Unset, the node behaves exactly as it did: no route asks for anything
//!    and CORS is permissive.
//! 2. Set, every route but `GET /health` needs `Authorization: Bearer <token>`:
//!    401 with `WWW-Authenticate: Bearer` without a known token, 403 for a
//!    `read` token on `POST /loom/attest`.
//! 3. Set, CORS stops being permissive.
//! 4. A token file that cannot be honoured stops the process at start.

mod common;

use axum::http::StatusCode;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use common::{send, TestEnv, TestEnvBuilder};
use loom_facade::access::CallerTokens;
use loom_facade::Security;

const ATTEST_TOKEN: &str = "agentbox-attest-token-for-tests";
const READ_TOKEN: &str = "dashboard-read-token-for-tests";

fn sha256_hex(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

fn token_file() -> String {
    format!(
        "# name scope sha256(token)\nagentbox attest {}\ndashboard read {}\n",
        sha256_hex(ATTEST_TOKEN),
        sha256_hex(READ_TOKEN),
    )
}

fn tokens() -> Security {
    Security {
        callers: Some(CallerTokens::parse(&token_file()).expect("token file parses")),
        ..Security::default()
    }
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

/// Every route the router mounts, with a body where the method takes one.
/// `GET /health` is deliberately not here: it is the one open route.
fn protected_routes() -> Vec<(&'static str, &'static str, Option<Value>)> {
    let mut routes = vec![
        ("GET", "/loom/generation", None),
        ("GET", "/generation", None),
        ("POST", "/loom/scaffold", Some(json!({"query": "ontology"}))),
        ("POST", "/scaffold", Some(json!({"query": "ontology"}))),
        ("POST", "/loom/sparql", Some(json!({"query": "ASK {}"}))),
        ("POST", "/sparql", Some(json!({"query": "ASK {}"}))),
        ("POST", "/loom/search", Some(json!({"query": "ontology"}))),
        ("POST", "/search", Some(json!({"query": "ontology"}))),
        (
            "POST",
            "/loom/search/semantic",
            Some(json!({"query": "ontology"})),
        ),
        (
            "POST",
            "/mcp",
            Some(json!({"jsonrpc": "2.0", "id": 1, "method": "ping"})),
        ),
        ("GET", "/mcp", None),
        (
            "POST",
            "/v1/chat/completions",
            Some(json!({"messages": [{"role": "user", "content": "hello"}]})),
        ),
        ("GET", "/v1/models", None),
        // Not a route at all, and not the open one either.
        ("GET", "/no-such-route", None),
        ("POST", "/health", None),
    ];
    if cfg!(feature = "attest") {
        routes.push(("GET", "/loom/attest/verify", None));
    }
    routes
}

#[cfg(feature = "attest")]
fn decision(case: &str) -> Value {
    json!({
        "case_id": case,
        "digest": "sha256:deadbeef",
        "outcome": "promote",
        "signer": "human:npub1testsigner",
        "at": "2026-09-22T12:00:00Z",
    })
}

fn env_with_ledger(dir: &tempfile::TempDir, security: Option<Security>) -> TestEnv {
    let builder = TestEnvBuilder::new().with_ledger_path(&dir.path().join("ledger.jsonl"));
    match security {
        Some(security) => builder.with_security(security).build(),
        None => builder.build(),
    }
}

// --- 1. unset = the node as it was -------------------------------------------

#[tokio::test]
async fn without_a_token_file_no_route_asks_for_a_token() {
    let dir = tempfile::tempdir().expect("tempdir");
    let env = env_with_ledger(&dir, None);

    let (status, headers, _) = send(env.router(), "GET", "/health", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get("www-authenticate").is_none());

    for (method, path, body) in protected_routes() {
        let (status, headers, _) = send(env.router(), method, path, &[], body).await;
        assert_ne!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
        assert_ne!(status, StatusCode::FORBIDDEN, "{method} {path}");
        assert!(headers.get("www-authenticate").is_none(), "{method} {path}");
    }

    // A stray Authorization header is ignored, not judged.
    let (status, _, _) = send(
        env.router(),
        "GET",
        "/loom/generation",
        &[("authorization", "Bearer whatever")],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[cfg(feature = "attest")]
#[tokio::test]
async fn without_a_token_file_anyone_may_still_attest() {
    let dir = tempfile::tempdir().expect("tempdir");
    let env = env_with_ledger(&dir, None);
    let (status, _, _) = send(
        env.router(),
        "POST",
        "/loom/attest",
        &[],
        Some(decision("case-open")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
}

#[tokio::test]
async fn without_a_token_file_cors_is_permissive_as_before() {
    let env = TestEnvBuilder::new().build();
    let (_, headers, _) = send(
        env.router(),
        "GET",
        "/loom/generation",
        &[("origin", "https://anywhere.example")],
        None,
    )
    .await;
    assert_eq!(
        headers
            .get("access-control-allow-origin")
            .and_then(|v| v.to_str().ok()),
        Some("*")
    );
}

// --- 2. set = a token on every route but GET /health --------------------------

#[tokio::test]
async fn health_stays_open() {
    let env = TestEnvBuilder::new().with_security(tokens()).build();
    let (status, _, body) = send(env.router(), "GET", "/health", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.is_object(), "the health document, not a refusal");
}

#[tokio::test]
async fn every_other_route_refuses_a_request_without_a_token() {
    let env = TestEnvBuilder::new().with_security(tokens()).build();
    for (method, path, body) in protected_routes() {
        let (status, headers, _) = send(env.router(), method, path, &[], body).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
        assert_eq!(
            headers
                .get("www-authenticate")
                .and_then(|v| v.to_str().ok()),
            Some("Bearer"),
            "{method} {path}"
        );
    }
}

#[tokio::test]
async fn an_unknown_or_misshapen_credential_is_refused() {
    let env = TestEnvBuilder::new().with_security(tokens()).build();
    let hash_as_token = bearer(&sha256_hex(READ_TOKEN));
    let truncated = bearer(&READ_TOKEN[..READ_TOKEN.len() - 1]);
    let padded = format!("Bearer {READ_TOKEN} ");
    for credential in [
        "Bearer not-a-configured-token",
        // The file holds hashes; a hash is not a token.
        hash_as_token.as_str(),
        truncated.as_str(),
        padded.as_str(),
        "Bearer",
        "Bearer ",
        "Basic ZGFzaGJvYXJkOnRva2Vu",
        READ_TOKEN,
        "",
    ] {
        let (status, headers, _) = send(
            env.router(),
            "GET",
            "/loom/generation",
            &[("authorization", credential)],
            None,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{credential:?}");
        assert_eq!(
            headers
                .get("www-authenticate")
                .and_then(|v| v.to_str().ok()),
            Some("Bearer"),
            "{credential:?}"
        );
    }
}

#[tokio::test]
async fn a_known_token_is_let_through_and_changes_nothing_else() {
    // With a valid token each route answers exactly as it does on an open node.
    let open = TestEnvBuilder::new().build();
    let guarded = TestEnvBuilder::new().with_security(tokens()).build();
    for token in [READ_TOKEN, ATTEST_TOKEN] {
        let credential = bearer(token);
        for (method, path, body) in protected_routes() {
            let (expected, _, _) = send(open.router(), method, path, &[], body.clone()).await;
            let (status, _, _) = send(
                guarded.router(),
                method,
                path,
                &[("authorization", credential.as_str())],
                body,
            )
            .await;
            assert_eq!(status, expected, "{method} {path}");
        }
    }
    // The scheme name is case-insensitive (RFC 9110 §11.1).
    let lower = format!("bearer {READ_TOKEN}");
    let (status, _, _) = send(
        guarded.router(),
        "GET",
        "/loom/generation",
        &[("authorization", lower.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[cfg(feature = "attest")]
#[tokio::test]
async fn attesting_needs_the_attest_scope() {
    let dir = tempfile::tempdir().expect("tempdir");
    let env = env_with_ledger(&dir, Some(tokens()));
    let read = bearer(READ_TOKEN);
    let attest = bearer(ATTEST_TOKEN);

    let (status, headers, _) = send(
        env.router(),
        "POST",
        "/loom/attest",
        &[],
        Some(decision("case-anon")),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(headers.get("www-authenticate").is_some());

    let (status, headers, _) = send(
        env.router(),
        "POST",
        "/loom/attest",
        &[("authorization", read.as_str())],
        Some(decision("case-read")),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "read is not attest");
    assert!(
        headers.get("www-authenticate").is_none(),
        "403 is not a prompt to authenticate again"
    );

    // A read token may still read the ledger's verdict, and nothing was written.
    let (status, _, verify) = send(
        env.router(),
        "GET",
        "/loom/attest/verify",
        &[("authorization", read.as_str())],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(verify["length"], 0);

    let (status, _, _) = send(
        env.router(),
        "POST",
        "/loom/attest",
        &[("authorization", attest.as_str())],
        Some(decision("case-attest")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (_, _, verify) = send(
        env.router(),
        "GET",
        "/loom/attest/verify",
        &[("authorization", attest.as_str())],
        None,
    )
    .await;
    assert_eq!(verify["ok"], true);
    assert_eq!(verify["length"], 1);
}

#[tokio::test]
async fn a_configured_but_unloaded_token_file_refuses_rather_than_serves_open() {
    // The config says tokens are required; nothing loaded them. Whoever built
    // this router skipped `Security::load`, and the answer must not be "open".
    let env = TestEnvBuilder::new()
        .with_unloaded_auth_tokens_file("/run/secrets/loom-tokens")
        .build();
    let (status, _, _) = send(env.router(), "GET", "/health", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    for (method, path, body) in protected_routes() {
        let (status, _, refusal) = send(
            env.router(),
            method,
            path,
            &[("authorization", bearer(READ_TOKEN).as_str())],
            body,
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{method} {path}");
        // The guard's own refusal, not a route's unrelated 503.
        assert_eq!(
            refusal["error"], "caller_tokens_not_loaded",
            "{method} {path}"
        );
    }
}

// --- 3. set = CORS is no longer permissive -------------------------------------

#[tokio::test]
async fn with_tokens_on_no_origin_is_allowed_unless_listed() {
    let env = TestEnvBuilder::new().with_security(tokens()).build();
    let credential = bearer(READ_TOKEN);
    for path in ["/health", "/loom/generation"] {
        let (status, headers, _) = send(
            env.router(),
            "GET",
            path,
            &[
                ("origin", "https://anywhere.example"),
                ("authorization", credential.as_str()),
            ],
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert!(
            headers.get("access-control-allow-origin").is_none(),
            "{path}: {headers:?}"
        );
    }
}

#[tokio::test]
async fn with_tokens_on_a_listed_origin_is_allowed_by_name() {
    let security = Security {
        cors_origins: vec!["https://forum.example.org".parse().expect("header value")],
        ..tokens()
    };
    let env = TestEnvBuilder::new().with_security(security).build();
    let credential = bearer(READ_TOKEN);

    let allow_origin = |headers: &axum::http::HeaderMap| {
        headers
            .get("access-control-allow-origin")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };

    let (_, headers, _) = send(
        env.router(),
        "GET",
        "/loom/generation",
        &[
            ("origin", "https://forum.example.org"),
            ("authorization", credential.as_str()),
        ],
        None,
    )
    .await;
    assert_eq!(
        allow_origin(&headers).as_deref(),
        Some("https://forum.example.org")
    );

    let (_, headers, _) = send(
        env.router(),
        "GET",
        "/loom/generation",
        &[
            ("origin", "https://elsewhere.example"),
            ("authorization", credential.as_str()),
        ],
        None,
    )
    .await;
    assert_eq!(allow_origin(&headers), None);

    // A browser's preflight carries no credential; it is answered by the CORS
    // layer, and tells the listed origin it may send `Authorization`.
    let (status, headers, _) = send(
        env.router(),
        "OPTIONS",
        "/loom/scaffold",
        &[
            ("origin", "https://forum.example.org"),
            ("access-control-request-method", "POST"),
            (
                "access-control-request-headers",
                "authorization,content-type",
            ),
        ],
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        allow_origin(&headers).as_deref(),
        Some("https://forum.example.org")
    );
    let allowed = headers
        .get("access-control-allow-headers")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    assert!(allowed.contains("authorization"), "{allowed}");
}

// --- 4. a token file that cannot be honoured stops the process -----------------

/// Run the real binary and return `(exit code, stderr)`. It must refuse and
/// exit by itself: one still running after the deadline is killed and reported
/// as `None`.
fn run_facade(env: &[(&str, &str)]) -> (Option<i32>, String) {
    use std::io::Read as _;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let scratch = tempfile::tempdir().expect("tempdir");
    let mut child = Command::new(env!("CARGO_BIN_EXE_loom-facade"))
        .env_clear()
        // Were it to get as far as serving, it would do so on a throwaway
        // loopback port over an empty directory.
        .env("LOOM_FACADE_PORT", "0")
        .env("LOOM_FACADE_BIND", "127.0.0.1")
        .env(
            "ONTOLOGY_INDEX",
            scratch.path().join("scaffold-index.json").as_os_str(),
        )
        .envs(env.iter().copied())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn loom-facade");

    let deadline = Instant::now() + Duration::from_secs(20);
    let code = loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            break status.code();
        }
        if Instant::now() >= deadline {
            child.kill().expect("kill");
            child.wait().expect("reap");
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .expect("stderr is piped")
        .read_to_string(&mut stderr)
        .expect("read stderr");
    (code, stderr)
}

#[cfg(unix)]
fn write_token_file(dir: &tempfile::TempDir, name: &str, text: &str, mode: u32) -> String {
    use std::os::unix::fs::PermissionsExt as _;

    let path = dir.path().join(name);
    std::fs::write(&path, text).expect("write token file");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).expect("chmod");
    path.to_string_lossy().into_owned()
}

#[cfg(unix)]
#[test]
fn a_token_file_that_cannot_be_honoured_stops_the_process() {
    let dir = tempfile::tempdir().expect("tempdir");
    let raw_token = "raw-token-pasted-where-its-hash-belongs";
    let missing = dir.path().join("absent").to_string_lossy().into_owned();
    let cases = [
        ("missing", missing, "cannot read"),
        (
            "group-readable",
            write_token_file(&dir, "group", &token_file(), 0o640),
            "group or others",
        ),
        (
            "world-readable",
            write_token_file(&dir, "world", &token_file(), 0o644),
            "group or others",
        ),
        (
            "malformed",
            write_token_file(
                &dir,
                "malformed",
                &format!("agentbox attest {raw_token}\n"),
                0o600,
            ),
            "line 1",
        ),
        (
            "empty",
            write_token_file(&dir, "empty", "# nobody yet\n", 0o600),
            "declares no caller",
        ),
    ];
    for (what, path, expected) in cases {
        let (code, stderr) = run_facade(&[("LOOM_AUTH_TOKENS_FILE", path.as_str())]);
        assert!(
            matches!(code, Some(c) if c != 0),
            "{what}: must exit non-zero by itself, got {code:?}\n{stderr}"
        );
        assert!(
            stderr.contains("LOOM_AUTH_TOKENS_FILE") && stderr.contains(expected),
            "{what}: the message must name the variable and the reason\n{stderr}"
        );
        assert!(!stderr.contains(raw_token), "{what}: {stderr}");
    }
}

#[test]
fn a_bind_address_that_is_not_an_address_stops_the_process() {
    let (code, stderr) = run_facade(&[("LOOM_FACADE_BIND", "localhost-ish")]);
    assert!(
        matches!(code, Some(c) if c != 0),
        "must exit non-zero by itself, got {code:?}\n{stderr}"
    );
    assert!(stderr.contains("LOOM_FACADE_BIND"), "{stderr}");
}

#[cfg(feature = "attest")]
#[test]
fn a_requester_set_that_is_not_keys_stops_the_process() {
    for list in ["not-a-key", "npub1anythingbech32isnotdecodedhere", ",,"] {
        let (code, stderr) = run_facade(&[("LOOM_ATTEST_REQUESTERS", list)]);
        assert!(
            matches!(code, Some(c) if c != 0),
            "{list}: must exit non-zero by itself, got {code:?}\n{stderr}"
        );
        assert!(
            stderr.contains("LOOM_ATTEST_REQUESTERS"),
            "{list}: {stderr}"
        );
    }
}

#[cfg(feature = "attest")]
#[test]
fn a_signer_roster_that_is_not_keys_stops_the_process() {
    for roster in ["not-a-key", "npub1anythingbech32isnotdecodedhere"] {
        let (code, stderr) = run_facade(&[("LOOM_ATTEST_SIGNERS", roster)]);
        assert!(
            matches!(code, Some(c) if c != 0),
            "{roster}: must exit non-zero by itself, got {code:?}\n{stderr}"
        );
        assert!(stderr.contains("LOOM_ATTEST_SIGNERS"), "{roster}: {stderr}");
    }
}

/// What the binary logs up to "listening", over an empty directory on a
/// throwaway loopback port.
#[cfg(feature = "attest")]
fn start_up_log(env: &[(&str, &str)]) -> String {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let scratch = tempfile::tempdir().expect("tempdir");
    let log = scratch.path().join("log");
    let mut child = Command::new(env!("CARGO_BIN_EXE_loom-facade"))
        .env_clear()
        .env("LOOM_FACADE_PORT", "0")
        .env("LOOM_FACADE_BIND", "127.0.0.1")
        .env("ONTOLOGY_INDEX", scratch.path().join("scaffold-index.json"))
        .envs(env.iter().copied())
        .stdout(std::fs::File::create(&log).expect("log file"))
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn loom-facade");
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut text = String::new();
    while Instant::now() < deadline && !text.contains("listening") {
        std::thread::sleep(Duration::from_millis(50));
        text = std::fs::read_to_string(&log).expect("read the log");
    }
    child.kill().expect("kill");
    child.wait().expect("reap");
    assert!(text.contains("listening"), "it never started: {text}");
    text
}

#[cfg(feature = "attest")]
#[test]
fn start_up_says_which_requester_rule_is_in_force() {
    let key = "4f355bdcb7cc0af728ef3cceb9615d90684bb5b2ca5f859ab0f0b704075871aa";
    let signers = ("LOOM_ATTEST_SIGNERS", key);
    let development = ("LOOM_INSECURE_DEV_TRUST_ANY_REQUESTER", "1");
    for (env, want) in [
        (vec![signers], "no requester list configured"),
        (
            vec![signers, ("LOOM_ATTEST_REQUESTERS", key)],
            "signed by one of the 1 listed requester keys",
        ),
        (vec![signers, development], "DEVELOPMENT ONLY"),
        (
            vec![signers, development, ("LOOM_ATTEST_REQUESTERS", key)],
            "LOOM_INSECURE_DEV_TRUST_ANY_REQUESTER has no effect",
        ),
    ] {
        let log = start_up_log(&env);
        assert!(log.contains(want), "{want:?} is not in:\n{log}");
        assert!(!log.contains(key), "keys are counted, not printed");
    }
}

#[cfg(feature = "attest")]
#[test]
fn the_development_switch_is_one_exact_value() {
    for value in ["true", "yes", "off", "2"] {
        let (code, stderr) = run_facade(&[("LOOM_INSECURE_DEV_TRUST_ANY_REQUESTER", value)]);
        assert!(
            matches!(code, Some(c) if c != 0),
            "{value}: must exit non-zero by itself, got {code:?}\n{stderr}"
        );
        assert!(
            stderr.contains("LOOM_INSECURE_DEV_TRUST_ANY_REQUESTER"),
            "{value}: {stderr}"
        );
    }
}
