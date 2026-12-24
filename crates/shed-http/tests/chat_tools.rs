//! The chat turn's tool loop, end to end: a fake engine that asks for tool
//! calls, a fake MCP server that answers them, and the reply the loop hands
//! back. The pieces are `shed-mcp`'s and `shed-llm`'s own tests; what this
//! file pins is the wiring between them â€” the tools array on the wire, the
//! executed call, the `role:"tool"` answer, and the round cap.

use chrono as _;
use reqwest as _;
use serde as _;
use shed_characters as _;
use shed_chat as _;
use shed_conversation::{
    conversation_filename, write_conversation_record_file, ConversationMessage, ConversationRecord,
    ConversationRoot,
};
use shed_llm as _;
use shed_mcp as _;
use shed_prompts as _;
use shed_store as _;
use shed_text as _;
use shed_tts as _;
use tracing as _;
use uuid as _;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use shed_config::{AppConfig, EnvSource};
use shed_http::build_router;
use shed_http::state::{AppCore, AppState};
use shed_models::{apply_discovered_payload, ModelCatalog};
use tower::ServiceExt;

fn base_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The engine's answers, in order; the last one repeats.
struct FakeEngine {
    url: String,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    requests: Arc<std::sync::Mutex<Vec<Value>>>,
}

impl FakeEngine {
    async fn start(replies: Vec<Value>) -> Self {
        let requests = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let app = {
            let requests = Arc::clone(&requests);
            let replies = Arc::new(std::sync::Mutex::new(replies));
            axum::Router::new().route(
                "/v1/chat/completions",
                axum::routing::post(move |request: axum::extract::Request| {
                    let requests = Arc::clone(&requests);
                    let replies = Arc::clone(&replies);
                    async move { handle_completion(request, requests, replies).await }
                }),
            )
        };
        let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
            Ok(listener) => listener,
            Err(error) => panic!("fake engine bind: {error}"),
        };
        let addr = match listener.local_addr() {
            Ok(addr) => addr,
            Err(error) => panic!("bound address: {error}"),
        };
        let url = format!("http://{addr}");
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => panic!("fake engine runtime: {error}"),
            };
            runtime.block_on(async {
                let _ = axum::serve(listener, app)
                    .with_graceful_shutdown(async move {
                        let _ = stopped.await;
                    })
                    .await;
            });
        });
        Self {
            url,
            shutdown: Some(shutdown),
            requests,
        }
    }

    fn request_count(&self) -> usize {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    fn request(&self, index: usize) -> Value {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)[index]
            .clone()
    }
}

impl Drop for FakeEngine {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
    }
}

async fn handle_completion(
    request: axum::extract::Request,
    requests: Arc<std::sync::Mutex<Vec<Value>>>,
    replies: Arc<std::sync::Mutex<Vec<Value>>>,
) -> axum::response::Response {
    use axum::response::IntoResponse;

    let bytes = axum::body::to_bytes(request.into_body(), usize::MAX)
        .await
        .unwrap_or_default();
    let payload: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let mut queue = replies
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let reply = if queue.len() > 1 {
        queue.remove(0)
    } else {
        queue.first().cloned().unwrap_or(Value::Null)
    };
    drop(queue);
    requests
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(payload);
    (
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        reply.to_string(),
    )
        .into_response()
}

/// A fake MCP server: `initialize`, a scripted tool list, and `tools/call`
/// answered with fixed text. The authorization header of every request is
/// recorded, because the market data service's guard reads it.
struct FakeMcp {
    url: String,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    calls: Arc<std::sync::Mutex<Vec<(String, Value)>>>,
    seen_auth: Arc<std::sync::Mutex<Vec<Option<String>>>>,
}

impl FakeMcp {
    async fn start(tools: Value, call_text: &str) -> Self {
        let calls = Arc::new(std::sync::Mutex::new(Vec::<(String, Value)>::new()));
        let seen_auth = Arc::new(std::sync::Mutex::new(Vec::new()));
        let app = {
            let calls = Arc::clone(&calls);
            let seen_auth = Arc::clone(&seen_auth);
            let tools = Arc::new(tools);
            let call_text = call_text.to_owned();
            axum::Router::new().route(
                "/mcp",
                axum::routing::post(move |request: axum::extract::Request| {
                    let calls = Arc::clone(&calls);
                    let seen_auth = Arc::clone(&seen_auth);
                    let tools = Arc::clone(&tools);
                    let call_text = call_text.clone();
                    async move { handle_mcp(request, tools, call_text, calls, seen_auth).await }
                }),
            )
        };
        let (url, shutdown) = serve_on_thread(app).await;
        Self {
            url,
            shutdown: Some(shutdown),
            calls,
            seen_auth,
        }
    }

    fn last_call(&self) -> Option<(String, Value)> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .last()
            .cloned()
    }

    fn seen_auth(&self) -> Vec<Option<String>> {
        self.seen_auth
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl Drop for FakeMcp {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
    }
}

/// Bind an ephemeral port and serve `app` on its own thread until the
/// returned sender is dropped; the URL it answers on comes back with it.
async fn serve_on_thread(app: axum::Router) -> (String, tokio::sync::oneshot::Sender<()>) {
    let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
        Ok(listener) => listener,
        Err(error) => panic!("fake server bind: {error}"),
    };
    let addr = match listener.local_addr() {
        Ok(addr) => addr,
        Err(error) => panic!("bound address: {error}"),
    };
    let url = format!("http://{addr}/mcp");
    let (shutdown, stopped) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => panic!("fake server runtime: {error}"),
        };
        runtime.block_on(async {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = stopped.await;
                })
                .await;
        });
    });
    (url, shutdown)
}

async fn handle_mcp(
    request: axum::extract::Request,
    tools: Arc<Value>,
    call_text: String,
    calls: Arc<std::sync::Mutex<Vec<(String, Value)>>>,
    seen_auth: Arc<std::sync::Mutex<Vec<Option<String>>>>,
) -> axum::response::Response {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    seen_auth
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(
            request
                .headers()
                .get(axum::http::header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned),
        );
    let bytes = axum::body::to_bytes(request.into_body(), usize::MAX)
        .await
        .unwrap_or_default();
    let payload: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let method = payload.get("method").and_then(Value::as_str).unwrap_or("");
    let id = payload.get("id").and_then(Value::as_i64).unwrap_or(0);

    let result = match method {
        "initialize" => json!({"protocolVersion": "2025-03-26"}),
        "tools/list" => json!({"tools": &*tools}),
        "tools/call" => call_result(&payload, &call_text, &calls),
        _ => return StatusCode::ACCEPTED.into_response(),
    };
    (
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string(),
    )
        .into_response()
}

/// The scripted answer to a tool call, recorded on the way. McTrader's own
/// `login` answers the password back as the token; every other tool answers
/// the fixed text.
fn call_result(
    payload: &Value,
    call_text: &str,
    calls: &std::sync::Mutex<Vec<(String, Value)>>,
) -> Value {
    let name = payload
        .get("params")
        .and_then(|params| params.get("name"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let arguments = payload
        .get("params")
        .and_then(|params| params.get("arguments"))
        .cloned()
        .unwrap_or(Value::Null);
    calls
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push((name.clone(), arguments));
    let text = if name == "login" {
        "session-jwt".to_owned()
    } else {
        call_text.to_owned()
    };
    json!({"content": [{"type": "text", "text": text}]})
}

fn last_call(mcp: &FakeMcp) -> (String, Value) {
    match mcp.last_call() {
        Some(call) => call,
        None => panic!("the MCP was called"),
    }
}

fn tool_call_reply(name: &str, arguments: &str) -> Value {
    json!({
        "choices": [{
            "message": {
                "content": null,
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": {"name": name, "arguments": arguments}
                }]
            },
            "finish_reason": "tool_calls"
        }]
    })
}

fn text_reply(text: &str) -> Value {
    json!({
        "choices": [{"message": {"content": text}, "finish_reason": "stop"}]
    })
}

fn state(engine: &FakeEngine, mcp: &FakeMcp) -> AppState {
    state_with(engine, mcp, &[])
}

fn state_with(engine: &FakeEngine, mcp: &FakeMcp, extra: &[(&str, &str)]) -> AppState {
    let storage = std::env::temp_dir().join(format!("shed-http-tools-{}", std::process::id()));
    let mut pairs: Vec<(String, String)> = vec![
        (
            "STORAGE_ROOT".to_owned(),
            storage.to_string_lossy().into_owned(),
        ),
        ("LM_ENGINE_HOST".to_owned(), engine.url.clone()),
        ("AI_MODEL".to_owned(), "test-model".to_owned()),
        (
            "MCTRADER_MCP_TRANSPORT".to_owned(),
            "streamable-http".to_owned(),
        ),
        ("MCTRADER_MCP_URL".to_owned(), mcp.url.clone()),
    ];
    pairs.extend(
        extra
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned())),
    );
    let source = EnvSource::from_file_values(pairs.into_iter().collect());
    let config = match AppConfig::from_source(&source, &base_dir()) {
        Ok(config) => config,
        Err(error) => panic!("test config: {error}"),
    };
    let mut catalog = ModelCatalog::default();
    apply_discovered_payload(
        &mut catalog,
        Some(&json!({"data": [{"id": "test-model"}]})),
        "http://engine/v1/models",
        &storage,
        None,
    );
    Arc::new(AppCore::new(config, catalog))
}

async fn chat(state: AppState, body: Value, forwarded: Option<&str>) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/api/chat")
        .header("content-type", "application/json");
    if let Some(address) = forwarded {
        builder = builder.header("x-forwarded-for", address);
    }
    let request = match builder.body(Body::from(body.to_string())) {
        Ok(request) => request,
        Err(error) => panic!("request: {error}"),
    };
    let response = match build_router(state).oneshot(request).await {
        Ok(response) => response,
        Err(error) => panic!("router: {error}"),
    };
    let status = response.status();
    let bytes = match response.into_body().collect().await {
        Ok(collected) => collected.to_bytes(),
        Err(error) => panic!("body: {error}"),
    };
    let payload = match serde_json::from_slice(&bytes) {
        Ok(payload) => payload,
        Err(error) => panic!("json: {error}"),
    };
    (status, payload)
}

#[tokio::test]
async fn a_tool_call_is_executed_and_answered() {
    let mcp = FakeMcp::start(
        json!([{"name": "get_prices", "description": "Prices", "inputSchema": {"type": "object"}}]),
        "AAPL 123.45",
    )
    .await;
    let engine = FakeEngine::start(vec![
        tool_call_reply(
            "get_prices",
            r#"{"symbols": ["AAPL"], "country_code": "US"}"#,
        ),
        text_reply("AAPL is at 123.45."),
    ])
    .await;

    let (status, payload) = chat(state(&engine, &mcp), json!({"message": "price?"}), None).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(payload["reply"], json!("AAPL is at 123.45."));
    assert_eq!(engine.request_count(), 2, "the turn asked twice");

    let first = engine.request(0);
    assert!(first["messages"][0]["content"]
        .as_str()
        .unwrap_or_default()
        .contains("When the user asks about McTrader"));
    let tools = first.get("tools").and_then(Value::as_array);
    assert!(
        tools.is_some_and(|tools| tools.iter().any(|tool| {
            tool.get("function")
                .and_then(|f| f.get("name"))
                .and_then(Value::as_str)
                == Some("get_prices")
        })),
        "the discovered tool is on offer"
    );

    let second = engine.request(1);
    let messages = second.get("messages").and_then(Value::as_array);
    assert!(
        messages.is_some_and(|messages| messages.iter().any(|message| {
            message.get("role").and_then(Value::as_str) == Some("tool")
                && message.get("content").and_then(Value::as_str) == Some("AAPL 123.45")
        })),
        "the tool's answer is in the second request"
    );

    let (name, arguments) = last_call(&mcp);
    assert_eq!(name, "get_prices");
    assert_eq!(
        arguments,
        json!({"symbols": ["AAPL"], "country_code": "US"})
    );
}

#[tokio::test]
async fn the_loop_stops_at_the_cap_and_answers_in_text() {
    let mcp = FakeMcp::start(
        json!([{"name": "get_prices", "description": "Prices", "inputSchema": {"type": "object"}}]),
        "AAPL 123.45",
    )
    .await;
    // The engine asks for a tool call forever; the last request carries no
    // tools, and the loop's final turn answers in text regardless.
    let engine = FakeEngine::start(vec![tool_call_reply("get_prices", "{}")]).await;

    let (status, payload) = chat(state(&engine, &mcp), json!({"message": "price?"}), None).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        engine.request_count(),
        shed_http::MAX_TOOL_ROUNDS + 1,
        "the cap is honoured, then one final turn without tools"
    );
    let last = engine.request(shed_http::MAX_TOOL_ROUNDS);
    assert!(
        last.get("tools").is_none(),
        "the final turn offers no tools: {last}"
    );
    assert!(payload["reply"].is_string());
}

#[tokio::test]
async fn a_declared_token_argument_receives_the_cached_session_token() {
    let mcp = FakeMcp::start(
        json!([{
            "name": "analyse_symbol",
            "description": "Analysis",
            "inputSchema": {"type": "object", "properties": {"symbol": {"type": "string"}, "token": {"type": "string"}}}
        }]),
        "analysis-json",
    )
    .await;
    let engine = FakeEngine::start(vec![
        tool_call_reply("analyse_symbol", r#"{"symbol": "AAPL"}"#),
        text_reply("done"),
    ])
    .await;
    let state = state(&engine, &mcp);

    // Sign in through the McTrader door first: the fake MCP's `login` tool
    // answers the password back as the token, McTrader's own behaviour.
    let (status, payload) = post_auth(&state, "/api/mcp/auth", Some("198.51.100.7")).await;
    assert_eq!(status, StatusCode::OK, "{payload}");
    assert_eq!(payload["token"], json!("session-jwt"));

    let (status, _) = chat(
        state.clone(),
        json!({"message": "analyse"}),
        Some("198.51.100.7"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_name, arguments) = last_call(&mcp);
    assert_eq!(
        arguments,
        json!({"symbol": "AAPL", "token": "session-jwt"}),
        "the tool that declares a token argument is given the caller's session token"
    );
}

#[tokio::test]
async fn a_caller_without_a_token_gets_no_injection() {
    let mcp = FakeMcp::start(
        json!([{
            "name": "analyse_symbol",
            "description": "Analysis",
            "inputSchema": {"type": "object", "properties": {"symbol": {"type": "string"}, "token": {"type": "string"}}}
        }]),
        "analysis-json",
    )
    .await;
    let engine = FakeEngine::start(vec![
        tool_call_reply("analyse_symbol", r#"{"symbol": "AAPL"}"#),
        text_reply("done"),
    ])
    .await;

    let (status, _) = chat(
        state(&engine, &mcp),
        json!({"message": "analyse"}),
        Some("198.51.100.9"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_name, arguments) = last_call(&mcp);
    assert_eq!(
        arguments,
        json!({"symbol": "AAPL"}),
        "no token was cached for this address, so nothing is injected"
    );
}

#[tokio::test]
async fn an_mds_call_carries_the_callers_cached_bearer() {
    // The market data service's MCP surface is behind the estate password:
    // the caller's cached bearer must ride on the session, or the guard
    // refuses discovery and the call alike. The two services get distinct
    // fakes — the tool cache is keyed by URL, and the engine's call must
    // route to the market data service, so the tool names differ.
    let mctrader = FakeMcp::start(
        json!([{"name": "analyse_symbol", "description": "Analysis", "inputSchema": {"type": "object"}}]),
        "analysis-json",
    )
    .await;
    let mds = FakeMcp::start(
        json!([{"name": "get_price", "description": "Price", "inputSchema": {"type": "object"}}]),
        "nvda-json",
    )
    .await;
    let engine = FakeEngine::start(vec![
        tool_call_reply("get_price", r#"{"symbol": "NVDA", "country_code": "US"}"#),
        text_reply("done"),
    ])
    .await;
    let state = state_with(
        &engine,
        &mctrader,
        &[
            ("MDS_MCP_TRANSPORT", "streamable-http"),
            ("MDS_MCP_URL", &mds.url),
        ],
    );
    // The caller signed in through the market data door earlier in the day.
    state.mds_tokens().store("198.51.100.7", "estate-bearer");

    let (status, payload) = chat(
        state.clone(),
        json!({"message": "price?"}),
        Some("198.51.100.7"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{payload}");
    let seen = mds.seen_auth();
    assert!(
        !seen.is_empty(),
        "the market data service was reached at all"
    );
    assert!(
        seen.iter()
            .all(|auth| auth.as_deref() == Some("Bearer estate-bearer")),
        "every request of the market data session carries the bearer: {seen:?}"
    );
    let (name, _) = last_call(&mds);
    assert_eq!(name, "get_price");
}

/// One of the two password doors, over the same router the chat uses.
async fn post_auth(state: &AppState, uri: &str, forwarded: Option<&str>) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(address) = forwarded {
        builder = builder.header("x-forwarded-for", address);
    }
    let request = match builder.body(Body::from(r#"{"password": "secret"}"#)) {
        Ok(request) => request,
        Err(error) => panic!("request: {error}"),
    };
    let response = match build_router(state.clone()).oneshot(request).await {
        Ok(response) => response,
        Err(error) => panic!("router: {error}"),
    };
    let status = response.status();
    let bytes = match response.into_body().collect().await {
        Ok(collected) => collected.to_bytes(),
        Err(error) => panic!("body: {error}"),
    };
    let payload = match serde_json::from_slice(&bytes) {
        Ok(payload) => payload,
        Err(error) => panic!("json: {error}"),
    };
    (status, payload)
}

/// An engine with no MCP service in reach: discovery offers nothing, so the turn
/// is the plain prompt-and-reply path the sampler tests are about.
async fn text_only_turn(reply: &str) -> (FakeEngine, FakeMcp) {
    let mcp = FakeMcp::start(json!([]), "").await;
    let engine = FakeEngine::start(vec![text_reply(reply)]).await;
    (engine, mcp)
}

#[tokio::test]
async fn role_play_isolated_prompt_has_no_market_tools_by_default() {
    let mcp = FakeMcp::start(
        json!([{"name": "get_prices", "description": "Prices", "inputSchema": {"type": "object"}}]),
        "AAPL 123.45",
    )
    .await;
    let engine = FakeEngine::start(vec![text_reply("The dragon arrives.")]).await;

    let (status, payload) = chat(
        state(&engine, &mcp),
        json!({"message": "The market is closed in this scene.", "delivery_style": "roleplay"}),
        None,
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{payload}");
    assert_eq!(payload["delivery_style"], json!("roleplay"));
    let request = engine.request(0);
    assert!(
        request.get("tools").is_none(),
        "Role Play offers no tools: {request}"
    );
    assert!(
        mcp.seen_auth().is_empty(),
        "Role Play does not discover MCP services"
    );
    assert_eq!(request["temperature"], json!(0.1));
    let system = request["messages"][0]["content"]
        .as_str()
        .unwrap_or_default();
    assert!(system.contains("Write the assistant reply in Role Play mode as"));
    assert!(!system.contains("When the user asks about McTrader"));
    assert!(!system.contains("Market data and broker tools"));
    assert!(!system.to_lowercase().contains("market data"));
    assert!(system.contains("Available tools:\n(none this turn)"));
}

#[tokio::test]
async fn role_play_market_request_opts_back_into_tools() {
    let mcp = FakeMcp::start(
        json!([{"name": "get_prices", "description": "Prices", "inputSchema": {"type": "object"}}]),
        "AAPL 123.45",
    )
    .await;
    let engine = FakeEngine::start(vec![
        tool_call_reply(
            "get_prices",
            r#"{"symbols": ["AAPL"], "country_code": "US"}"#,
        ),
        text_reply("AAPL is at 123.45."),
    ])
    .await;

    let (status, payload) = chat(
        state(&engine, &mcp),
        json!({"message": "What is the price of AAPL?", "delivery_style": "roleplay"}),
        None,
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{payload}");
    assert_eq!(payload["delivery_style"], json!("roleplay"));
    let first = engine.request(0);
    assert!(
        first.get("tools").is_some(),
        "an explicit price request enables tools"
    );
    assert_eq!(last_call(&mcp).0, "get_prices");
}

#[tokio::test]
async fn degenerate_reply_is_retried_with_a_short_history_free_request() {
    let noise = "1  ".repeat(600);
    let engine =
        FakeEngine::start(vec![text_reply(&noise), text_reply("A coherent answer.")]).await;
    let mcp = FakeMcp::start(json!([]), "").await;

    let (status, payload) = chat(
        state(&engine, &mcp),
        json!({"message": "What is 2+2?", "delivery_style": "normal", "client_id": "deadbeefdeadbeefdeadbeefdeadbeef"}),
        None,
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{payload}");
    assert_eq!(payload["reply"], json!("A coherent answer."));
    assert_eq!(engine.request_count(), 2);
    let recovery = engine.request(1);
    assert_eq!(recovery["max_tokens"], json!(512));
    assert_eq!(recovery["max_new_tokens"], json!(512));
    assert_eq!(recovery["messages"].as_array().map_or(0, Vec::len), 2);
    assert!(recovery["messages"][0]["content"]
        .as_str()
        .unwrap_or_default()
        .contains("Recovery instruction"));
}

#[tokio::test]
async fn persistent_degenerate_reply_gets_a_safe_fallback() {
    let noise = "1  ".repeat(600);
    let engine = FakeEngine::start(vec![text_reply(&noise)]).await;
    let mcp = FakeMcp::start(json!([]), "").await;

    let (status, payload) = chat(
        state(&engine, &mcp),
        json!({"message": "What is 2+2?", "delivery_style": "normal", "client_id": "cafebabecafebabecafebabecafebabe"}),
        None,
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{payload}");
    assert_eq!(
        payload["reply"],
        json!("I'm sorry, I couldn't form a coherent reply. Please try again.")
    );
    assert_eq!(engine.request_count(), 2);
}

fn write_degenerate_history(browser: &str) {
    let storage = std::env::temp_dir().join(format!("shed-http-tools-{}", std::process::id()));
    let filename = conversation_filename(&format!("client-{browser}"))
        .unwrap_or_else(|error| panic!("conversation filename: {error}"));
    let root = ConversationRoot {
        memory_dir: storage.join("Conversations"),
    };
    let path = root.record_path(&filename, Some("greg-en-gb"));
    let record = ConversationRecord {
        messages: vec![
            ConversationMessage {
                role: "user".to_owned(),
                content: "Earlier question".to_owned(),
                timestamp: "2026-12-24T07:00:00+00:00".to_owned(),
            },
            ConversationMessage {
                role: "assistant".to_owned(),
                content: "1  ".repeat(600),
                timestamp: "2026-12-24T07:01:00+00:00".to_owned(),
            },
        ],
        ..Default::default()
    };
    write_conversation_record_file(&path, &record)
        .unwrap_or_else(|error| panic!("write conversation fixture: {error}"));
}

#[tokio::test]
async fn degenerate_history_is_not_sent_back_to_the_engine() {
    let browser = "abcdef0123456789abcdef0123456789";
    write_degenerate_history(browser);
    let engine = FakeEngine::start(vec![text_reply("A coherent answer.")]).await;
    let mcp = FakeMcp::start(json!([]), "").await;
    let (status, payload) = chat(
        state(&engine, &mcp),
        json!({"message": "What is 2+2?", "delivery_style": "normal", "client_id": browser}),
        None,
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{payload}");
    let request = engine.request(0);
    let messages = request["messages"].as_array().cloned().unwrap_or_default();
    assert_eq!(
        messages.len(),
        3,
        "only the corrupt assistant turn was filtered: {request}"
    );
    assert!(!messages
        .iter()
        .any(|message| message["role"] == "assistant"));
    assert!(!messages.iter().any(|message| {
        message["content"]
            .as_str()
            .unwrap_or_default()
            .contains("1 1 1")
    }));
}

#[tokio::test]
async fn an_in_love_turn_sends_the_sources_sampler_block() {
    let (engine, mcp) = text_only_turn("[smiles] Hello, my darling.").await;

    let (status, payload) = chat(
        state(&engine, &mcp),
        json!({"message": "hello", "delivery_style": "in-love"}),
        None,
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{payload}");
    assert_eq!(payload["delivery_style"], json!("in-love"));
    let request = engine.request(0);
    assert_eq!(request["temperature"], json!(0.1), "in-love stays cold");
    assert_eq!(request["repeat_penalty"], json!(1.1));
    assert_eq!(request["repeat_last_n"], json!(512));
    assert_eq!(request["presence_penalty"], json!(0.0));
    assert_eq!(request["frequency_penalty"], json!(0.0));
    assert_eq!(
        request["dry_multiplier"],
        json!(0.8),
        "DRY is the loop-breaker"
    );
    assert_eq!(request["dry_base"], json!(1.75));
    assert_eq!(request["dry_allowed_length"], json!(2));
    assert_eq!(request["dry_penalty_last_n"], json!(4096));
    assert_eq!(request["stop"], json!(["<|endoftext|>", "<|user|>"]));
    assert_eq!(
        request["chat_template_kwargs"]["enable_thinking"],
        json!(false)
    );
}

#[tokio::test]
async fn each_mode_picks_its_own_temperature_and_an_unknown_mode_reads_normal() {
    let (engine, mcp) = text_only_turn("Boo.").await;
    let (status, _) = chat(
        state(&engine, &mcp),
        json!({"message": "hi", "delivery_style": "spooky"}),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(engine.request(0)["temperature"], json!(0.65));

    let (status, payload) = chat(
        state(&engine, &mcp),
        json!({"message": "hi", "delivery_style": "panto"}),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{payload}");
    assert_eq!(payload["delivery_style"], json!("normal"));
    assert_eq!(
        engine.request(1)["temperature"],
        json!(0.1),
        "a mode the page does not offer is sampled as normal"
    );
}

#[tokio::test]
async fn the_turns_system_message_carries_the_mode_prompt_the_tone_list_and_the_clock() {
    let (engine, mcp) = text_only_turn("Oh, you are here at last.").await;

    let (status, _) = chat(
        state(&engine, &mcp),
        json!({"message": "hello", "delivery_style": "in-love"}),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let system = engine.request(0)["messages"][0]["content"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(
        system.contains("Write the assistant reply in an overly affectionate and loving mode."),
        "the in-love template itself is in the prompt"
    );
    assert!(
        !system.contains("User request:"),
        "the template's worked example is cut, the real request travels as its own message"
    );
    assert!(system.contains("Trusted runtime context:"));
    assert!(system.contains("Available voice tone tags:"));
    assert!(system.contains("- alluring: lower, slower, softer - warm and intimate"));
}

#[tokio::test]
async fn the_second_turn_carries_the_first_turns_rows_back_to_the_engine() {
    let (engine, mcp) = text_only_turn("[laughs] First reply.").await;
    let browser = "0123456789abcdef0123456789abcdef";

    let (status, _) = chat(
        state(&engine, &mcp),
        json!({"message": "remember me", "client_id": browser, "delivery_style": "in-love"}),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = chat(
        state(&engine, &mcp),
        json!({"message": "and again", "client_id": browser, "delivery_style": "in-love"}),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(engine.request_count(), 2);

    let second = engine.request(1);
    let messages = second["messages"].as_array().cloned().unwrap_or_default();
    assert_eq!(messages[0]["role"], json!("system"));
    assert_eq!(
        messages[1],
        json!({"role": "user", "content": "remember me"}),
        "the first turn's question is back in the prompt"
    );
    assert_eq!(
        messages[2],
        json!({"role": "assistant", "content": "[laughs] First reply."}),
        "and so is the reply it got"
    );
    assert_eq!(
        messages[3],
        json!({"role": "user", "content": "and again"}),
        "with this turn's words after them"
    );
}
