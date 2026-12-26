//! `GET /health` says, as a plain boolean, whether `POST /loom/attest` is open
//! to the network: both the decision signers (`LOOM_ATTEST_SIGNERS`) and the
//! caller tokens (`LOOM_AUTH_TOKENS_FILE`) off while the listener is not on
//! loopback. The unauthenticated route carries no sentence and no bind
//! address; the start-up warning is built from the detailed value.
#![cfg(feature = "attest")]

mod common;

use axum::http::StatusCode;
use serde_json::Value;
use sha2::{Digest, Sha256};

use common::{send, TestEnvBuilder};
use loom_facade::access::CallerTokens;
use loom_facade::routes::decision_event::SignerRoster;
use loom_facade::Security;

const KEY: &str = "4f355bdcb7cc0af728ef3cceb9615d90684bb5b2ca5f859ab0f0b704075871aa";

fn signers() -> Security {
    Security {
        attest_signers: Some(SignerRoster::parse(KEY).expect("roster")),
        ..Security::default()
    }
}

fn tokens() -> Security {
    let hash = hex::encode(Sha256::digest(b"a-caller-token-for-the-exposure-tests"));
    Security {
        callers: Some(CallerTokens::parse(&format!("svc attest {hash}\n")).expect("tokens")),
        ..Security::default()
    }
}

async fn health(bind: &str, security: Option<Security>) -> Value {
    let builder = TestEnvBuilder::new().with_facade_bind(bind);
    let env = match security {
        Some(security) => builder.with_security(security).build(),
        None => builder.build(),
    };
    let (status, _, body) = send(env.router(), "GET", "/health", &[], None).await;
    assert_eq!(status, StatusCode::OK);
    body
}

async fn exposure(bind: &str, security: Option<Security>) -> Value {
    health(bind, security).await["attest_exposure"].clone()
}

#[tokio::test]
async fn off_and_listening_on_every_interface_is_open_to_the_network() {
    for bind in ["0.0.0.0", "::", "192.168.1.20"] {
        let body = health(bind, None).await;
        assert_eq!(body["attest_exposure"], true, "{bind}: {body}");
        let text = body.to_string();
        assert!(!text.contains("any client"), "{bind}: no sentence: {text}");
        assert!(
            !text.contains("LOOM_ATTEST_SIGNERS") && !text.contains("LOOM_AUTH_TOKENS_FILE"),
            "{bind}: names no setting: {text}"
        );
        assert!(!text.contains(bind), "{bind}: no bind address: {text}");
        assert!(!text.contains("svc"), "no caller names: {text}");
    }
}

#[tokio::test]
async fn off_on_loopback_is_not_reported_open() {
    for bind in ["127.0.0.1", "127.9.9.9", "::1"] {
        let body = health(bind, None).await;
        assert_eq!(body["attest_exposure"], false, "{bind}: {body}");
        assert!(!body.to_string().contains("any client"), "{bind}: {body}");
    }
}

#[tokio::test]
async fn either_setting_closes_it() {
    for (what, security) in [("signers", signers()), ("tokens", tokens())] {
        let block = exposure("0.0.0.0", Some(security)).await;
        assert_eq!(block, false, "{what}: {block}");
    }
}
