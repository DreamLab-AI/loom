//! The ontology tools against a mock façade.
//!
//! The mock answers on `POST /mcp` with the envelope the façade's tool plane
//! produces, so these tests pin the client to that wire and nothing else.

use std::time::Duration;

use loom_client::{
    BrowseKind, ChatRequest, Error, LoomClient, Message, TOOL_INVALID_ARGUMENTS,
    TOOL_RETRIEVAL_FAILED, TOOL_UNKNOWN,
};
use serde_json::{json, Value};
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

fn client(server: &MockServer) -> LoomClient {
    LoomClient::builder(format!("{}/v1", server.uri()))
        .timeout(Duration::from_secs(5))
        .retry_backoff(Duration::from_millis(1))
        .build()
}

/// A successful `tools/call` envelope.
fn tool_result(result: &Value, grounding: &Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 1,
        "result": {
            "content": [{ "type": "text", "text": result.to_string() }],
            "structuredContent": { "result": result, "grounding": grounding },
            "isError": false
        }
    })
}

fn navigated() -> Value {
    json!({ "status": "navigated", "corpus_backed": false, "generation": "g-7", "degraded": [] })
}

fn rpc_error(code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": 1, "error": { "code": code, "message": message } })
}

/// Mount one tool: a call naming `tool` with `arguments` gets `response`.
async fn mount(server: &MockServer, tool: &str, arguments: Value, response: Value) {
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(body_partial_json(json!({
            "jsonrpc": "2.0",
            "method": "tools/call",
            "params": { "name": tool, "arguments": arguments }
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(response))
        .expect(1)
        .mount(server)
        .await;
}

fn listing() -> Value {
    json!({ "jsonrpc": "2.0", "id": 1, "result": { "tools": [
        { "name": "loom.browse", "description": "Find addresses.",
          "inputSchema": { "type": "object", "required": ["query"] } },
        { "name": "loom.resolve", "description": "Read addresses.",
          "inputSchema": { "type": "object", "required": ["iris"] } }
    ] } })
}

async fn mount_listing(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(body_partial_json(json!({ "method": "tools/list" })))
        .respond_with(ResponseTemplate::new(200).set_body_json(listing()))
        .mount(server)
        .await;
}

#[tokio::test]
async fn tools_are_called_at_the_root_not_under_v1() {
    let server = MockServer::start().await;
    mount(
        &server,
        "loom.manifest",
        json!({}),
        tool_result(&json!({ "terms": 3 }), &navigated()),
    )
    .await;

    let answer = client(&server).manifest(None).await.unwrap();
    assert_eq!(answer.tool, "loom.manifest");
    assert_eq!(answer.result["terms"], 3);
    assert_eq!(answer.grounding.generation.as_deref(), Some("g-7"));
    assert_eq!(answer.grounding.status.as_deref(), Some("navigated"));
    assert!(!answer.grounding.corpus_backed);
}

#[tokio::test]
async fn each_verb_sends_the_arguments_the_contract_names() {
    let server = MockServer::start().await;
    let ok = tool_result(&json!({}), &navigated());
    mount(
        &server,
        "loom.manifest",
        json!({ "salience": 12 }),
        ok.clone(),
    )
    .await;
    mount(
        &server,
        "loom.browse",
        json!({ "query": "gate", "kind": "term", "n": 4 }),
        ok.clone(),
    )
    .await;
    mount(
        &server,
        "loom.resolve",
        json!({ "iris": ["confidence-gate", "urn:ngm:class:scaffold"] }),
        ok.clone(),
    )
    .await;
    mount(
        &server,
        "loom.sparql",
        json!({ "query": "ASK { ?s ?p ?o }" }),
        ok.clone(),
    )
    .await;
    mount(
        &server,
        "loom.neighbours",
        json!({ "iri": "scaffold", "limit": 9 }),
        ok.clone(),
    )
    .await;
    mount(
        &server,
        "loom.paths",
        json!({ "from": "a", "to": "b", "max_hops": 3 }),
        ok,
    )
    .await;

    let c = client(&server);
    c.manifest(Some(12)).await.unwrap();
    c.browse("gate", BrowseKind::Term, Some(4)).await.unwrap();
    c.resolve(&["confidence-gate", "urn:ngm:class:scaffold"])
        .await
        .unwrap();
    c.sparql("ASK { ?s ?p ?o }").await.unwrap();
    c.neighbours("scaffold", Some(9)).await.unwrap();
    c.paths("a", "b", Some(3)).await.unwrap();
}

#[tokio::test]
async fn an_omitted_bound_is_left_to_the_facade() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .respond_with(|request: &Request| {
            let body: Value = request.body_json().unwrap();
            let arguments = &body["params"]["arguments"];
            assert!(arguments.get("n").is_none(), "{arguments}");
            assert_eq!(arguments["kind"], "any");
            ResponseTemplate::new(200).set_body_json(tool_result(&json!({}), &navigated()))
        })
        .expect(1)
        .mount(&server)
        .await;

    client(&server)
        .browse("gate", BrowseKind::default(), None)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_resolve_that_finds_nothing_succeeds_and_says_so() {
    let server = MockServer::start().await;
    mount(
        &server,
        "loom.resolve",
        json!({ "iris": ["no-such-term"] }),
        tool_result(
            &json!({ "engaged": false, "block": "" }),
            &json!({ "status": "no-match", "corpus_backed": false, "generation": "g-7",
                     "degraded": ["semantic-unavailable: not ready"] }),
        ),
    )
    .await;

    let answer = client(&server).resolve(&["no-such-term"]).await.unwrap();
    assert!(!answer.grounding.corpus_backed);
    assert_eq!(answer.grounding.status.as_deref(), Some("no-match"));
    assert_eq!(
        answer.grounding.degraded,
        vec!["semantic-unavailable: not ready"]
    );
}

#[tokio::test]
async fn a_resolve_that_serves_content_is_corpus_backed() {
    let server = MockServer::start().await;
    mount(
        &server,
        "loom.resolve",
        json!({ "iris": ["scaffold"] }),
        tool_result(
            &json!({ "engaged": true, "block": "## Scaffold" }),
            &json!({ "status": "verbatim", "corpus_backed": true, "generation": "g-7", "degraded": [] }),
        ),
    )
    .await;

    let answer = client(&server).resolve(&["scaffold"]).await.unwrap();
    assert!(answer.grounding.corpus_backed);
    assert_eq!(answer.result["block"], "## Scaffold");
}

#[tokio::test]
async fn a_refusal_carries_its_code_and_is_not_retried() {
    for (code, message) in [
        (
            TOOL_INVALID_ARGUMENTS,
            "missing or empty string argument: query",
        ),
        (
            TOOL_RETRIEVAL_FAILED,
            "only read-form SPARQL queries are permitted",
        ),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .respond_with(ResponseTemplate::new(200).set_body_json(rpc_error(code, message)))
            .expect(1)
            .mount(&server)
            .await;

        match client(&server).sparql("DROP ALL").await {
            Err(Error::Tool {
                tool,
                code: got,
                message: said,
                ..
            }) => {
                assert_eq!(tool, "loom.sparql");
                assert_eq!(got, code);
                assert_eq!(said, message);
            }
            other => panic!("expected a tool refusal, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn a_server_error_is_retried_then_answered() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(tool_result(&json!({}), &navigated())),
        )
        .expect(1)
        .mount(&server)
        .await;

    client(&server).neighbours("scaffold", None).await.unwrap();
}

#[tokio::test]
async fn a_server_without_a_tool_plane_is_an_http_error() {
    let server = MockServer::start().await;
    match client(&server).manifest(None).await {
        Err(Error::Http { status: 404, .. }) => {}
        other => panic!("expected HTTP 404, got {other:?}"),
    }
}

#[tokio::test]
async fn an_answer_without_structured_content_is_malformed() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "jsonrpc": "2.0", "id": 1,
            "result": { "content": [{ "type": "text", "text": "{}" }] }
        })))
        .mount(&server)
        .await;

    assert!(matches!(
        client(&server).manifest(None).await,
        Err(Error::Malformed { .. })
    ));
}

#[tokio::test]
async fn the_caller_token_goes_out_on_tools_chat_and_models() {
    let server = MockServer::start().await;
    let bearer = || header("authorization", "Bearer t0ken");
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(bearer())
        .respond_with(
            ResponseTemplate::new(200).set_body_json(tool_result(&json!({}), &navigated())),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(bearer())
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{ "finish_reason": "stop", "message": { "content": "hi" } }]
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(bearer())
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": [] })))
        .expect(1)
        .mount(&server)
        .await;

    let c = LoomClient::builder(format!("{}/v1", server.uri()))
        .bearer_token("t0ken")
        .build();
    c.manifest(None).await.unwrap();
    c.chat(ChatRequest::new("m", vec![Message::user("hello")]))
        .await
        .unwrap();
    c.models().await.unwrap();
}

#[tokio::test]
async fn no_token_means_no_authorization_header() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .respond_with(|request: &Request| {
            assert!(!request.headers.contains_key("authorization"));
            ResponseTemplate::new(200).set_body_json(tool_result(&json!({}), &navigated()))
        })
        .expect(1)
        .mount(&server)
        .await;

    client(&server).manifest(None).await.unwrap();
}

#[tokio::test]
async fn a_guarded_node_refuses_a_client_with_no_token() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .respond_with(
            ResponseTemplate::new(401).set_body_json(json!({ "error": "unauthenticated" })),
        )
        .expect(1)
        .mount(&server)
        .await;

    // 401 is the caller's to fix, so it is reported at once, not retried.
    match client(&server).manifest(None).await {
        Err(Error::Http { status: 401, .. }) => {}
        other => panic!("expected HTTP 401, got {other:?}"),
    }
}

#[tokio::test]
async fn the_contract_becomes_function_definitions() {
    let server = MockServer::start().await;
    mount_listing(&server).await;

    let tools = client(&server).tools().await.unwrap();
    assert_eq!(tools.len(), 2);
    let definitions = tools.definitions();
    assert_eq!(definitions[0]["type"], "function");
    assert_eq!(definitions[0]["function"]["name"], "loom_browse");
    assert_eq!(definitions[0]["function"]["description"], "Find addresses.");
    assert_eq!(
        definitions[0]["function"]["parameters"]["required"][0],
        "query"
    );
    assert_eq!(tools.specs()[1].wire_name, "loom.resolve");
}

#[tokio::test]
async fn a_model_tool_call_is_run_and_answered_as_a_tool_message() {
    let server = MockServer::start().await;
    mount_listing(&server).await;
    mount(
        &server,
        "loom.browse",
        json!({ "query": "gate" }),
        tool_result(
            &json!({ "candidates": [{ "iri": "urn:ngm:class:confidence-gate" }] }),
            &navigated(),
        ),
    )
    .await;

    let c = client(&server);
    let tools = c.tools().await.unwrap();
    let call = json!({
        "id": "call_9",
        "type": "function",
        "function": { "name": "loom_browse", "arguments": "{\"query\":\"gate\"}" }
    });
    let message = c.run_tool_call(&tools, &call).await;

    assert_eq!(message["role"], "tool");
    assert_eq!(message["tool_call_id"], "call_9");
    let content: Value = serde_json::from_str(message["content"].as_str().unwrap()).unwrap();
    assert_eq!(
        content["result"]["candidates"][0]["iri"],
        "urn:ngm:class:confidence-gate"
    );
    assert_eq!(content["grounding"]["corpus_backed"], false);
    assert_eq!(content["grounding"]["generation"], "g-7");
}

#[tokio::test]
async fn a_tool_the_facade_does_not_list_is_refused_without_a_request() {
    let server = MockServer::start().await;
    mount_listing(&server).await;
    let c = client(&server);
    let tools = c.tools().await.unwrap();

    match c.call_function(&tools, "loom_delete", json!({})).await {
        Err(Error::Tool { code, .. }) => assert_eq!(code, TOOL_UNKNOWN),
        other => panic!("expected an unknown-tool refusal, got {other:?}"),
    }
    // Only the listing reached the server.
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_failed_tool_call_reaches_the_model_as_an_error_message() {
    let server = MockServer::start().await;
    mount_listing(&server).await;
    let c = client(&server);
    let tools = c.tools().await.unwrap();

    let unknown = c
        .run_tool_call(
            &tools,
            &json!({ "id": "a", "function": { "name": "loom_delete", "arguments": "{}" } }),
        )
        .await;
    let content: Value = serde_json::from_str(unknown["content"].as_str().unwrap()).unwrap();
    assert!(content["error"]
        .as_str()
        .unwrap()
        .contains("not in the tool contract"));

    let garbled = c
        .run_tool_call(
            &tools,
            &json!({ "id": "b", "function": { "name": "loom_browse", "arguments": "{oops" } }),
        )
        .await;
    assert_eq!(garbled["tool_call_id"], "b");
    let content: Value = serde_json::from_str(garbled["content"].as_str().unwrap()).unwrap();
    assert!(content["error"]
        .as_str()
        .unwrap()
        .contains("not valid JSON"));
}
