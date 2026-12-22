//! Tool discovery and invocation: the two MCP calls the chat loop makes.
//!
//! `list_tools` is what `agent.py:1911`'s cached listing does — the tool
//! definitions a service offers, reused for `cache_ttl_seconds` so a chat
//! turn does not pay for a session every message. `call_tool` is the
//! invocation `call_mctrader_mcp_tool` (`agent.py:2072`) makes, minus the
//! token injection the caller owns: this crate reports the result, and the
//! HTTP layer decides what the model sees.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use shed_config::McpConfig;

use crate::session::Session;
use crate::token::NormalizedCallResult;

/// One tool as `tools/list` describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct McpTool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

/// The tools a configured service offers, over one session. The bearer is
/// what the service's guard accepts — MDS's MCP surface is behind the estate
/// password; a service without a guard ignores it.
pub async fn list_tools(config: &McpConfig, bearer: Option<&str>) -> Result<Vec<McpTool>, String> {
    crate::preflight(config)?;
    let timeout = Duration::from_secs(u64::try_from(config.timeout_seconds).unwrap_or(600));
    tokio::time::timeout(timeout, async {
        let mut session = Session::connect(&config.url, bearer).await?;
        let result = session.request("tools/list", json!({})).await?;
        parse_tools(&result)
    })
    .await
    .map_err(|_| "MCP tools/list timed out".to_owned())?
}

fn parse_tools(result: &Value) -> Result<Vec<McpTool>, String> {
    let tools = result
        .get("tools")
        .and_then(Value::as_array)
        .ok_or_else(|| "The MCP tools/list answer carried no tools".to_owned())?;
    tools
        .iter()
        .map(|tool| {
            Ok(McpTool {
                name: tool
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_owned(),
                description: tool
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                input_schema: tool
                    .get("inputSchema")
                    .cloned()
                    .unwrap_or_else(|| json!({"type": "object"})),
            })
        })
        .collect()
}

/// One tool invocation, normalized the way `normalize_mcp_call_result`
/// (`utils/mcp.py:118`) does: the caller reads `.text` for the model and
/// `.is_error` for the failure.
pub async fn call_tool(
    config: &McpConfig,
    name: &str,
    arguments: &Value,
    bearer: Option<&str>,
) -> Result<NormalizedCallResult, String> {
    crate::preflight(config)?;
    let timeout = Duration::from_secs(u64::try_from(config.timeout_seconds).unwrap_or(600));
    tokio::time::timeout(timeout, async {
        let mut session = Session::connect(&config.url, bearer).await?;
        let result = session
            .request("tools/call", json!({"name": name, "arguments": arguments}))
            .await?;
        Ok(crate::token::normalize_call_result(&result))
    })
    .await
    .map_err(|_| "MCP tool call timed out".to_owned())?
}

/// The per-service tool-list cache (`MCTRADER_MCP_CACHE`, `agent.py:955`):
/// a discovered list reused for the block's `cache_ttl_seconds`. Only
/// successes are cached — a failed listing is retried on the next turn, as
/// the source's error path empties its cache entry.
/// The cache's shape: one entry per service URL.
type ToolEntries = HashMap<String, (Vec<McpTool>, Instant)>;

#[derive(Clone, Default)]
pub struct ToolCache {
    entries: Arc<Mutex<ToolEntries>>,
}

impl ToolCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The cached list for this block, or a fresh one when the cache is
    /// empty, expired, or the key is new. The bearer belongs to whoever
    /// asked first; the list itself is the same for every caller, so the
    /// cache is keyed by URL alone.
    pub async fn tools_for(
        &self,
        config: &McpConfig,
        bearer: Option<&str>,
    ) -> Result<Vec<McpTool>, String> {
        let key = config.url.clone();
        let ttl = u64::try_from(config.cache_ttl_seconds).unwrap_or(30).max(1);
        if let Some((tools, stored_at)) = self.lock().get(&key) {
            if stored_at.elapsed().as_secs() < ttl {
                return Ok(tools.clone());
            }
        }
        let tools = list_tools(config, bearer).await?;
        self.lock().insert(key, (tools.clone(), Instant::now()));
        Ok(tools)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ToolEntries> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shed_config::EnvSource;

    /// The workspace denies `expect`; a failed test says what it expected.
    fn expect_ok<T>(result: Result<T, String>, what: &str) -> T {
        match result {
            Ok(value) => value,
            Err(error) => panic!("{what}: {error}"),
        }
    }

    fn config(pairs: &[(&str, &str)]) -> McpConfig {
        let source = EnvSource::from_file_values(
            pairs
                .iter()
                .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                .collect(),
        );
        match McpConfig::from_source(&source) {
            Ok(config) => config,
            Err(error) => panic!("synthetic config must parse: {error}"),
        }
    }

    fn streamable(url: &str) -> McpConfig {
        config(&[
            ("MCTRADER_MCP_TRANSPORT", "streamable-http"),
            ("MCTRADER_MCP_URL", url),
        ])
    }

    #[test]
    fn a_tools_list_answer_becomes_tools() {
        let result = json!({"tools": [
            {"name": "get_prices", "description": "Prices for a list", "inputSchema": {"type": "object"}},
            {"name": "screen_market", "description": "Screener rows"}
        ]});
        let tools = expect_ok(parse_tools(&result), "the answer must parse");
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0].name, "get_prices");
        assert_eq!(tools[0].description, "Prices for a list");
        assert_eq!(
            tools[1].input_schema,
            json!({"type": "object"}),
            "a missing schema is an empty object"
        );
    }

    #[test]
    fn an_answer_without_tools_is_an_error() {
        assert!(parse_tools(&json!({})).is_err());
    }

    #[tokio::test]
    async fn the_cache_serves_a_stored_list_and_refetches_when_expired() {
        let server = FakeToolServer::start().await;
        let url = server.url();
        let cache = ToolCache::new();
        // A one-second floor is the config's own; the cache honours it.
        let mut config = streamable(&url);
        config.cache_ttl_seconds = 1;

        let first = expect_ok(cache.tools_for(&config, None).await, "must list");
        assert_eq!(first.len(), 1);
        assert_eq!(server.list_calls(), 1);

        let second = expect_ok(cache.tools_for(&config, None).await, "must list");
        assert_eq!(second.len(), 1);
        assert_eq!(server.list_calls(), 1, "the cached list is reused");

        std::thread::sleep(std::time::Duration::from_millis(1100));
        let _ = expect_ok(cache.tools_for(&config, None).await, "must list");
        assert_eq!(server.list_calls(), 2, "an expired list is refetched");
    }

    #[tokio::test]
    async fn a_call_reaches_the_server_with_its_arguments() {
        let server = FakeToolServer::start().await;
        let url = server.url();
        let result = expect_ok(
            call_tool(
                &streamable(&url),
                "get_prices",
                &json!({"symbols": ["AAPL"]}),
                None,
            )
            .await,
            "must call",
        );
        assert!(!result.is_error);
        assert_eq!(result.text, "prices-json");
        assert_eq!(
            server.last_arguments(),
            Some(json!({"symbols": ["AAPL"]})),
            "the arguments travel verbatim"
        );
    }

    #[tokio::test]
    async fn the_bearer_travels_on_every_request_of_the_session() {
        // MDS's MCP surface is behind the estate password: the session's
        // bearer must be on the handshake and on the call, or the guard
        // refuses the whole session.
        let server = FakeToolServer::start().await;
        let url = server.url();
        let _ = expect_ok(
            call_tool(
                &streamable(&url),
                "get_prices",
                &json!({}),
                Some("estate-bearer"),
            )
            .await,
            "must call",
        );
        assert_eq!(
            server.seen_auth(),
            vec![
                Some("Bearer estate-bearer".to_owned()),
                Some("Bearer estate-bearer".to_owned()),
                Some("Bearer estate-bearer".to_owned()),
            ],
            "initialize, the notification and tools/call all carry the bearer"
        );
    }

    /// A fake MCP server that answers `tools/list` with one tool and
    /// `tools/call` with a fixed text result, counting the listings and
    /// recording the authorization header of every request.
    struct FakeToolServer {
        url: String,
        shutdown: Option<tokio::sync::oneshot::Sender<()>>,
        list_calls: std::sync::Arc<std::sync::atomic::AtomicU32>,
        last_arguments: std::sync::Arc<std::sync::Mutex<Option<Value>>>,
        seen_auth: std::sync::Arc<std::sync::Mutex<Vec<Option<String>>>>,
    }

    impl FakeToolServer {
        async fn start() -> Self {
            let list_calls = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
            let last_arguments = std::sync::Arc::new(std::sync::Mutex::new(None::<Value>));
            let seen_auth = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let app = {
                let list_calls = std::sync::Arc::clone(&list_calls);
                let last_arguments = std::sync::Arc::clone(&last_arguments);
                let seen_auth = std::sync::Arc::clone(&seen_auth);
                axum::Router::new().route(
                    "/mcp",
                    axum::routing::post(move |request: axum::extract::Request| {
                        let list_calls = std::sync::Arc::clone(&list_calls);
                        let last_arguments = std::sync::Arc::clone(&last_arguments);
                        let seen_auth = std::sync::Arc::clone(&seen_auth);
                        async move { handle(request, list_calls, last_arguments, seen_auth).await }
                    }),
                )
            };
            let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
                Ok(listener) => listener,
                Err(error) => panic!("fake server bind: {error}"),
            };
            let addr = match listener.local_addr() {
                Ok(addr) => addr,
                Err(error) => panic!("bound address: {error}"),
            };
            let url = format!("http://{addr}/mcp");
            let shutdown = spawn_server(listener, app);
            Self {
                url,
                shutdown: Some(shutdown),
                list_calls,
                last_arguments,
                seen_auth,
            }
        }

        fn url(&self) -> String {
            self.url.clone()
        }

        fn list_calls(&self) -> u32 {
            self.list_calls.load(std::sync::atomic::Ordering::SeqCst)
        }

        fn last_arguments(&self) -> Option<Value> {
            self.last_arguments
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        }

        fn seen_auth(&self) -> Vec<Option<String>> {
            self.seen_auth
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        }
    }

    impl Drop for FakeToolServer {
        fn drop(&mut self) {
            if let Some(shutdown) = self.shutdown.take() {
                let _ = shutdown.send(());
            }
        }
    }

    /// Serve `app` on its own thread until the returned sender is dropped.
    fn spawn_server(
        listener: tokio::net::TcpListener,
        app: axum::Router,
    ) -> tokio::sync::oneshot::Sender<()> {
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
        shutdown
    }

    async fn handle(
        request: axum::extract::Request,
        list_calls: std::sync::Arc<std::sync::atomic::AtomicU32>,
        last_arguments: std::sync::Arc<std::sync::Mutex<Option<Value>>>,
        seen_auth: std::sync::Arc<std::sync::Mutex<Vec<Option<String>>>>,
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
            "initialize" => json!({"protocolVersion": crate::session::PROTOCOL_VERSION}),
            "tools/list" => {
                list_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                json!({"tools": [{"name": "get_prices", "description": "Prices"}]})
            }
            "tools/call" => {
                *last_arguments
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = payload
                    .get("params")
                    .and_then(|params| params.get("arguments"))
                    .cloned();
                json!({"content": [{"type": "text", "text": "prices-json"}]})
            }
            _ => return StatusCode::ACCEPTED.into_response(),
        };
        (
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string(),
        )
            .into_response()
    }
}
