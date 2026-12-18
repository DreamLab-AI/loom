//! The ontology tools: browse, resolve and query the corpus directly, without
//! asking the model.
//!
//! `chat` grounds a request by having the façade inject what it judged
//! relevant. These calls are the other way in: the caller, or an agent loop the
//! caller runs, asks the corpus for exactly what it wants. Six verbs are
//! served — [`manifest`](LoomClient::manifest), [`browse`](LoomClient::browse),
//! [`resolve`](LoomClient::resolve), [`sparql`](LoomClient::sparql),
//! [`neighbours`](LoomClient::neighbours) and [`paths`](LoomClient::paths) —
//! and every answer carries a [`Grounding`] saying which corpus generation it
//! came from and whether the corpus backed it.
//!
//! # Driving a model with them
//!
//! [`LoomClient::tools`] fetches the façade's own tool contract as a
//! [`ToolSet`]. [`ToolSet::definitions`] is the `tools` array for an
//! OpenAI-compatible chat request, and [`LoomClient::run_tool_call`] executes
//! one of the model's `tool_calls` and returns the `role: "tool"` message to
//! append. The contract is read from the node, never restated here, so a client
//! cannot drift from the façade it is talking to.
//!
//! ```no_run
//! # async fn demo() -> Result<(), loom_client::Error> {
//! use loom_client::LoomClient;
//! use serde_json::json;
//!
//! let client = LoomClient::from_env();
//! let tools = client.tools().await?;
//!
//! // Hand `tools.definitions()` to the model as the request's `tools`, then
//! // answer each entry of the reply's `tool_calls`:
//! let call = json!({
//!     "id": "call_1",
//!     "function": { "name": "loom_browse", "arguments": "{\"query\":\"grounding\"}" }
//! });
//! let message = client.run_tool_call(&tools, &call).await;
//! assert_eq!(message["role"], "tool");
//! # Ok(()) }
//! ```
//!
//! # The wire
//!
//! The façade serves these tools as JSON-RPC on `POST {root}/mcp`, the same
//! route a remote host uses. Callers hold typed methods and never build or
//! parse a JSON-RPC envelope; the one place the protocol shows is the `code` of
//! an [`Error::Tool`], which is the façade's JSON-RPC error code, named by the
//! `TOOL_*` constants here.

use serde_json::{json, Value};

use crate::client::{LoomClient, ERROR_BODY_LIMIT};
use crate::error::{truncate, Error, Result};

/// JSON-RPC code for a tool name the façade does not serve.
pub const TOOL_UNKNOWN: i64 = -32601;
/// JSON-RPC code for arguments the tool rejected: the caller asked wrongly.
pub const TOOL_INVALID_ARGUMENTS: i64 = -32602;
/// The façade's code for a retrieval failure: the node could not look. A
/// refused SPARQL form and an unavailable graph store both land here.
pub const TOOL_RETRIEVAL_FAILED: i64 = -32000;

/// Which family of corpus unit [`LoomClient::browse`] searches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum BrowseKind {
    /// Every unit family.
    #[default]
    Any,
    /// Terms: the classes of the ontology.
    Term,
    /// Terms that carry a mapping to data. Empty until the corpus has any.
    Mapping,
    /// Terms that carry an attested computation. Empty until the corpus has any.
    AttestedComputation,
}

impl BrowseKind {
    /// The wire spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::Term => "term",
            Self::Mapping => "mapping",
            Self::AttestedComputation => "attested-computation",
        }
    }
}

/// Where an answer came from, and whether the corpus stands behind it.
///
/// Read [`corpus_backed`](Self::corpus_backed) before trusting content: a
/// resolve that found nothing is a successful call whose grounding says so.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Grounding {
    /// The façade's own word for what happened: `verbatim` when a resolve
    /// served corpus content, `no-match` when it found none, `navigated` for
    /// the tools that return addresses, structure or query rows.
    pub status: Option<String>,
    /// True only when corpus content was served through the confidence gate.
    /// It is false for `browse`, `neighbours`, `paths`, `sparql` and
    /// `manifest` by design: they return addresses and structure, not content.
    pub corpus_backed: bool,
    /// The corpus generation that answered.
    pub generation: Option<String>,
    /// The digest of the corpus content that generation was built from.
    pub content_digest: Option<String>,
    /// Accelerators that were unavailable for this call. Empty when none were.
    pub degraded: Vec<String>,
    /// The whole grounding object, for fields this type omits.
    pub raw: Value,
}

impl Grounding {
    fn from_value(raw: Value) -> Self {
        let text = |key: &str| raw.get(key).and_then(Value::as_str).map(ToOwned::to_owned);
        Self {
            status: text("status"),
            corpus_backed: raw
                .get("corpus_backed")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            generation: text("generation"),
            content_digest: text("content_digest"),
            degraded: raw
                .get("degraded")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(ToOwned::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            raw,
        }
    }
}

/// One tool's answer.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ToolAnswer {
    /// The tool that answered, by its wire name (`loom.browse`).
    pub tool: String,
    /// The tool's payload. Its shape is the tool's own; see each verb.
    pub result: Value,
    /// Where the answer came from.
    pub grounding: Grounding,
}

/// One tool of the façade's contract.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ToolSpec {
    /// The name the façade knows the tool by, e.g. `loom.browse`.
    pub wire_name: String,
    /// The name offered to a model, e.g. `loom_browse`. Function names in an
    /// OpenAI-compatible request may not contain a dot.
    pub function_name: String,
    /// What the tool does, in the façade's words.
    pub description: String,
    /// JSON Schema for the tool's arguments.
    pub parameters: Value,
}

/// The façade's tool contract, as fetched by [`LoomClient::tools`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolSet {
    specs: Vec<ToolSpec>,
}

impl ToolSet {
    /// Build a set from the `tools` array of a `tools/list` result.
    ///
    /// Entries without a string `name` are skipped.
    #[must_use]
    pub fn from_listing(tools: &[Value]) -> Self {
        let specs = tools
            .iter()
            .filter_map(|tool| {
                let wire_name = tool.get("name")?.as_str()?.to_owned();
                Some(ToolSpec {
                    function_name: function_name(&wire_name),
                    description: tool
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    parameters: tool
                        .get("inputSchema")
                        .cloned()
                        .unwrap_or_else(|| json!({ "type": "object" })),
                    wire_name,
                })
            })
            .collect();
        Self { specs }
    }

    /// The tools, in the order the façade listed them.
    #[must_use]
    pub fn specs(&self) -> &[ToolSpec] {
        &self.specs
    }

    /// Whether the façade listed no tools.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.specs.is_empty()
    }

    /// How many tools the façade listed.
    #[must_use]
    pub fn len(&self) -> usize {
        self.specs.len()
    }

    /// The `tools` array for an OpenAI-compatible chat request.
    ///
    /// ```
    /// # use loom_client::ToolSet;
    /// # use serde_json::json;
    /// let set = ToolSet::from_listing(&[json!({
    ///     "name": "loom.browse",
    ///     "description": "Find addresses.",
    ///     "inputSchema": { "type": "object" }
    /// })]);
    /// let definitions = set.definitions();
    /// assert_eq!(definitions[0]["type"], "function");
    /// assert_eq!(definitions[0]["function"]["name"], "loom_browse");
    /// ```
    #[must_use]
    pub fn definitions(&self) -> Value {
        Value::Array(
            self.specs
                .iter()
                .map(|spec| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": spec.function_name,
                            "description": spec.description,
                            "parameters": spec.parameters,
                        }
                    })
                })
                .collect(),
        )
    }

    /// The wire name for a tool a model asked for.
    ///
    /// Accepts either spelling, so a model that echoes `loom.browse` and one
    /// that echoes `loom_browse` both resolve. `None` when the façade listed
    /// no such tool: the lookup is a table, never a guess from the spelling.
    ///
    /// ```
    /// # use loom_client::ToolSet;
    /// # use serde_json::json;
    /// let set = ToolSet::from_listing(&[json!({ "name": "loom.browse" })]);
    /// assert_eq!(set.wire_name("loom_browse"), Some("loom.browse"));
    /// assert_eq!(set.wire_name("loom.browse"), Some("loom.browse"));
    /// assert_eq!(set.wire_name("loom_delete"), None);
    /// ```
    #[must_use]
    pub fn wire_name(&self, name: &str) -> Option<&str> {
        self.specs
            .iter()
            .find(|spec| spec.function_name == name || spec.wire_name == name)
            .map(|spec| spec.wire_name.as_str())
    }
}

/// The model-facing spelling of a wire name: every character an
/// OpenAI-compatible function name may not carry becomes `_`.
fn function_name(wire_name: &str) -> String {
    wire_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

impl LoomClient {
    /// The session index: what the corpus covers, how well it is grounded, its
    /// most salient addresses and anything currently degraded.
    ///
    /// Call it once at the start of a session. `salience` is how many salient
    /// addresses to list; `None` takes the façade's default, and the façade
    /// clamps whatever is asked to its own ceiling.
    ///
    /// # Errors
    ///
    /// As [`LoomClient::call_tool`].
    pub async fn manifest(&self, salience: Option<usize>) -> Result<ToolAnswer> {
        let mut arguments = json!({});
        if let Some(n) = salience {
            arguments["salience"] = json!(n);
        }
        self.call_tool("loom.manifest", arguments).await
    }

    /// Candidate addresses for a query: IRIs, titles, scores and provenance.
    ///
    /// It returns no corpus content by design. Follow with
    /// [`resolve`](Self::resolve) for the addresses worth reading; resolving
    /// every hit reproduces the cost of injection without its simplicity.
    ///
    /// # Errors
    ///
    /// As [`LoomClient::call_tool`]. An empty `query` is
    /// [`TOOL_INVALID_ARGUMENTS`].
    pub async fn browse(
        &self,
        query: &str,
        kind: BrowseKind,
        n: Option<usize>,
    ) -> Result<ToolAnswer> {
        let mut arguments = json!({ "query": query, "kind": kind.as_str() });
        if let Some(n) = n {
            arguments["n"] = json!(n);
        }
        self.call_tool("loom.browse", arguments).await
    }

    /// Read addresses as their canonical, reviewed markdown, through the same
    /// confidence gate and token budget the chat plane uses.
    ///
    /// This is the only tool that returns corpus content, in
    /// `result["block"]`. A resolve that finds nothing succeeds with
    /// [`Grounding::corpus_backed`] false: check it before using the block.
    /// `iris` takes full IRIs or the bare slugs `browse` returns.
    ///
    /// # Errors
    ///
    /// As [`LoomClient::call_tool`]. An empty list is
    /// [`TOOL_INVALID_ARGUMENTS`].
    pub async fn resolve<S: AsRef<str>>(&self, iris: &[S]) -> Result<ToolAnswer> {
        let iris: Vec<&str> = iris.iter().map(AsRef::as_ref).collect();
        self.call_tool("loom.resolve", json!({ "iris": iris }))
            .await
    }

    /// Read-only SPARQL over the reasoned closure. Read forms only, and the
    /// façade enforces a `LIMIT`.
    ///
    /// # Errors
    ///
    /// As [`LoomClient::call_tool`]. A write form, a syntax error and an
    /// unavailable graph store are all [`TOOL_RETRIEVAL_FAILED`].
    pub async fn sparql(&self, query: &str) -> Result<ToolAnswer> {
        self.call_tool("loom.sparql", json!({ "query": query }))
            .await
    }

    /// The typed neighbours of an address: superclasses, inferred ancestors,
    /// relations and backlinks. An unknown address succeeds with
    /// `result["found"]` false.
    ///
    /// # Errors
    ///
    /// As [`LoomClient::call_tool`].
    pub async fn neighbours(&self, iri: &str, limit: Option<usize>) -> Result<ToolAnswer> {
        let mut arguments = json!({ "iri": iri });
        if let Some(limit) = limit {
            arguments["limit"] = json!(limit);
        }
        self.call_tool("loom.neighbours", arguments).await
    }

    /// The shortest typed path between two addresses, searched to `max_hops`.
    /// No path within the bound succeeds with `result["found"]` false.
    ///
    /// # Errors
    ///
    /// As [`LoomClient::call_tool`].
    pub async fn paths(&self, from: &str, to: &str, max_hops: Option<usize>) -> Result<ToolAnswer> {
        let mut arguments = json!({ "from": from, "to": to });
        if let Some(max_hops) = max_hops {
            arguments["max_hops"] = json!(max_hops);
        }
        self.call_tool("loom.paths", arguments).await
    }

    /// Call a tool by its wire name with raw arguments.
    ///
    /// The typed verbs are this with the arguments built for you. Use it for a
    /// tool this crate has no method for yet.
    ///
    /// Each attempt is given [`tool_timeout`](crate::LoomClientBuilder::tool_timeout),
    /// not the chat timeout. A transport failure or a 5xx is retried after
    /// [`retry_backoff`](crate::LoomClientBuilder::retry_backoff), up to
    /// [`max_attempts`](crate::LoomClientBuilder::max_attempts). A refusal from
    /// the tool itself is never retried.
    ///
    /// # Errors
    ///
    /// [`Error::Transport`] or [`Error::Http`] when the call fails and retrying
    /// did not help — a 401 means the node wants a
    /// [`bearer_token`](crate::LoomClientBuilder::bearer_token), a 404 that the
    /// server is not a Loom façade. [`Error::Tool`] when the façade refused the
    /// call. [`Error::Malformed`] when the answer was not a tool result.
    pub async fn call_tool(&self, tool: &str, arguments: Value) -> Result<ToolAnswer> {
        let params = json!({ "name": tool, "arguments": arguments });
        let result = self.rpc("tools/call", &params, tool).await?;
        let structured = result
            .get("structuredContent")
            .ok_or_else(|| Error::Malformed {
                base: self.base.clone(),
                detail: format!("{tool} answered without structuredContent"),
            })?;
        Ok(ToolAnswer {
            tool: tool.to_owned(),
            result: structured.get("result").cloned().unwrap_or(Value::Null),
            grounding: Grounding::from_value(
                structured.get("grounding").cloned().unwrap_or(Value::Null),
            ),
        })
    }

    /// The façade's tool contract.
    ///
    /// Fetch it once per session and reuse it: the contract changes only when
    /// the façade is redeployed.
    ///
    /// # Errors
    ///
    /// [`Error::Transport`] or [`Error::Http`] when the call fails,
    /// [`Error::Malformed`] when the answer lists no `tools` array.
    pub async fn tools(&self) -> Result<ToolSet> {
        let result = self.rpc("tools/list", &json!({}), "tools/list").await?;
        let listing = result
            .get("tools")
            .and_then(Value::as_array)
            .ok_or_else(|| Error::Malformed {
                base: self.base.clone(),
                detail: "tools/list answered without a tools array".to_owned(),
            })?;
        Ok(ToolSet::from_listing(listing))
    }

    /// Call the tool a model asked for, by either spelling of its name.
    ///
    /// `arguments` is the tool-call's argument object. A model sends it as a
    /// JSON string; [`run_tool_call`](Self::run_tool_call) parses that for you.
    ///
    /// # Errors
    ///
    /// [`Error::Tool`] with [`TOOL_UNKNOWN`] when `tools` lists no such tool —
    /// decided locally, with no request sent. Otherwise as
    /// [`LoomClient::call_tool`].
    pub async fn call_function(
        &self,
        tools: &ToolSet,
        name: &str,
        arguments: Value,
    ) -> Result<ToolAnswer> {
        let Some(wire_name) = tools.wire_name(name) else {
            return Err(Error::Tool {
                base: self.base.clone(),
                tool: name.to_owned(),
                code: TOOL_UNKNOWN,
                message: "not in the tool contract this façade listed; no request was sent"
                    .to_owned(),
            });
        };
        self.call_tool(wire_name, arguments).await
    }

    /// Execute one entry of a model's `tool_calls` and return the
    /// `role: "tool"` message to append to the conversation.
    ///
    /// It never fails: a refused or failed call becomes a message whose content
    /// is `{"error": …}`, because the model is the party that can act on it —
    /// by correcting its arguments or by saying the corpus could not answer. A
    /// successful call's content is `{"result": …, "grounding": {…}}` with the
    /// grounding trimmed to `status`, `corpus_backed` and `generation`.
    pub async fn run_tool_call(&self, tools: &ToolSet, call: &Value) -> Value {
        let name = call
            .pointer("/function/name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let content = match parse_arguments(call.pointer("/function/arguments")) {
            Err(detail) => json!({ "error": detail }),
            Ok(arguments) => match self.call_function(tools, name, arguments).await {
                Ok(answer) => json!({
                    "result": answer.result,
                    "grounding": {
                        "status": answer.grounding.status,
                        "corpus_backed": answer.grounding.corpus_backed,
                        "generation": answer.grounding.generation,
                    }
                }),
                Err(e) => json!({ "error": e.to_string() }),
            },
        };
        json!({
            "role": "tool",
            "tool_call_id": call.get("id").cloned().unwrap_or(Value::Null),
            "content": content.to_string(),
        })
    }

    /// One JSON-RPC exchange with the tool route, retried where the failure is
    /// the transport's and not the tool's.
    async fn rpc(&self, method: &str, params: &Value, subject: &str) -> Result<Value> {
        let mut attempt = 1;
        loop {
            match self.rpc_once(method, params, subject).await {
                Err(e) if e.is_transient() && attempt < self.max_attempts => {
                    attempt += 1;
                    tokio::time::sleep(self.retry_backoff).await;
                }
                other => return other,
            }
        }
    }

    async fn rpc_once(&self, method: &str, params: &Value, subject: &str) -> Result<Value> {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let resp = self
            .authorised(self.http.post(format!("{}/mcp", self.root())))
            .timeout(self.tool_timeout)
            .json(&body)
            .send()
            .await
            .map_err(|source| Error::Transport {
                base: self.base.clone(),
                source,
            })?;
        let status = resp.status().as_u16();
        let text = resp.text().await.map_err(|source| Error::Transport {
            base: self.base.clone(),
            source,
        })?;
        if !(200..300).contains(&status) {
            return Err(Error::Http {
                base: self.base.clone(),
                status,
                body: truncate(&text, ERROR_BODY_LIMIT),
            });
        }
        let parsed: Value = serde_json::from_str(&text).map_err(|e| Error::Malformed {
            base: self.base.clone(),
            detail: format!("tool response was not JSON: {e}"),
        })?;
        if let Some(err) = parsed.get("error").filter(|e| !e.is_null()) {
            return Err(Error::Tool {
                base: self.base.clone(),
                tool: subject.to_owned(),
                code: err.get("code").and_then(Value::as_i64).unwrap_or(0),
                message: err
                    .get("message")
                    .and_then(Value::as_str)
                    .map_or_else(|| err.to_string(), ToOwned::to_owned),
            });
        }
        parsed
            .get("result")
            .cloned()
            .ok_or_else(|| Error::Malformed {
                base: self.base.clone(),
                detail: format!("{subject} answered with neither a result nor an error"),
            })
    }
}

/// A tool-call's arguments, which a model sends as a JSON string and some
/// servers pass through as an object. Absent arguments are an empty object.
fn parse_arguments(raw: Option<&Value>) -> std::result::Result<Value, String> {
    match raw {
        None | Some(Value::Null) => Ok(json!({})),
        Some(Value::Object(map)) => Ok(Value::Object(map.clone())),
        Some(Value::String(text)) if text.trim().is_empty() => Ok(json!({})),
        Some(Value::String(text)) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(map)) => Ok(Value::Object(map)),
            Ok(_) => Err("tool arguments must be a JSON object".to_owned()),
            Err(e) => Err(format!("tool arguments were not valid JSON: {e}")),
        },
        Some(_) => Err("tool arguments must be a JSON object".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_function_name_carries_no_dot() {
        assert_eq!(function_name("loom.browse"), "loom_browse");
        assert_eq!(function_name("loom.attested-probe"), "loom_attested-probe");
        assert_eq!(function_name("a.b.c"), "a_b_c");
    }

    #[test]
    fn a_wire_name_is_looked_up_not_derived() {
        // Two dots: replacing the first underscore would yield "a.b_c", which
        // the façade does not serve. The table returns what was listed.
        let set = ToolSet::from_listing(&[json!({ "name": "a.b.c" })]);
        assert_eq!(set.wire_name("a_b_c"), Some("a.b.c"));
    }

    #[test]
    fn a_listing_entry_without_a_name_is_skipped() {
        let set = ToolSet::from_listing(&[json!({ "description": "nameless" })]);
        assert!(set.is_empty());
        assert_eq!(set.len(), 0);
    }

    #[test]
    fn arguments_arrive_as_a_string_or_an_object() {
        assert_eq!(
            parse_arguments(Some(&json!("{\"query\":\"x\"}"))),
            Ok(json!({ "query": "x" }))
        );
        assert_eq!(
            parse_arguments(Some(&json!({ "query": "x" }))),
            Ok(json!({ "query": "x" }))
        );
        assert_eq!(parse_arguments(None), Ok(json!({})));
        assert_eq!(parse_arguments(Some(&json!(""))), Ok(json!({})));
        assert!(parse_arguments(Some(&json!("[1]"))).is_err());
        assert!(parse_arguments(Some(&json!("{not json"))).is_err());
    }

    #[test]
    fn grounding_defaults_to_not_backed() {
        let g = Grounding::from_value(Value::Null);
        assert!(!g.corpus_backed);
        assert_eq!(g.status, None);
        assert_eq!(g.degraded, Vec::<String>::new());
    }
}
