//! One streamable-http MCP session: initialise, call `login`, read the token.
//!
//! The three posts mirror what `run_mctrader_mcp_session` (`agent.py:1846`)
//! does through the Python `mcp` client — `initialize`, then the
//! `notifications/initialized` notification, then the tool call — and the
//! response reading covers both shapes a streamable-http server may answer
//! with: a plain JSON body, or an SSE stream whose `data:` line carries the
//! JSON-RPC response.

use std::time::Duration;

use futures_util::StreamExt;
use serde_json::{json, Value};
use shed_config::McpConfig;

/// The protocol version the Python client negotiates on the wire.
const PROTOCOL_VERSION: &str = "2025-03-26";
const CLIENT_NAME: &str = "entity-in-the-shed";
const CLIENT_VERSION: &str = "0.1.0";
const SESSION_HEADER: &str = "mcp-session-id";

/// The login call `api_mcp_auth` makes (`agent.py:8871-8905`): validate the
/// block, open a session, call its `login` tool with the password, and return
/// the session token the result carries. The caller decides what an
/// error-shaped token means; this function only reports failures to reach one.
pub async fn mcp_login(config: &McpConfig, password: &str) -> Result<String, String> {
    config.validate()?;
    let transport = config.transport();
    if transport != "streamable-http" {
        return Err(format!(
            "MCP login needs the streamable-http transport; this block is configured for '{transport}'"
        ));
    }
    let timeout = Duration::from_secs(u64::try_from(config.timeout_seconds).unwrap_or(600));
    tokio::time::timeout(timeout, run_login_session(&config.url, password))
        .await
        .map_err(|_| "MCP login timed out".to_owned())?
}

async fn run_login_session(url: &str, password: &str) -> Result<String, String> {
    let client = reqwest::Client::new();

    let initialize = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {"name": CLIENT_NAME, "version": CLIENT_VERSION},
        },
    });
    let response = post_json(&client, url, &initialize, None).await?;
    let session_id = session_header(&response);
    read_response(response, 1).await?;

    let notification = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    post_json(&client, url, &notification, session_id.as_deref()).await?;

    let call = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {"name": "login", "arguments": {"password": password}},
    });
    let response = post_json(&client, url, &call, session_id.as_deref()).await?;
    finish_login(&read_response(response, 2).await?)
}

fn finish_login(result: &Value) -> Result<String, String> {
    let normalized = crate::token::normalize_call_result(result);
    if normalized.is_error {
        return Err(if normalized.text.trim().is_empty() {
            "MCP login failed".to_owned()
        } else {
            normalized.text.clone()
        });
    }
    // An empty token is not a failure here: `api_mcp_auth`
    // (`agent.py:8884-8888`) is what decides that an empty or error-shaped
    // token means a rejected password.
    Ok(crate::token::extract_login_token(&normalized))
}

async fn post_json(
    client: &reqwest::Client,
    url: &str,
    payload: &Value,
    session_id: Option<&str>,
) -> Result<reqwest::Response, String> {
    let mut request = client
        .post(url)
        .header(
            reqwest::header::ACCEPT,
            "application/json, text/event-stream",
        )
        .json(payload);
    if let Some(session_id) = session_id {
        request = request.header(SESSION_HEADER, session_id);
    }
    let response = request
        .send()
        .await
        .map_err(|error| format!("MCP request to {url} failed: {error}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("MCP request to {url} failed with status {status}"));
    }
    Ok(response)
}

fn session_header(response: &reqwest::Response) -> Option<String> {
    response
        .headers()
        .get(SESSION_HEADER)
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

async fn read_response(response: reqwest::Response, id: i64) -> Result<Value, String> {
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_lowercase();
    if content_type.contains("text/event-stream") {
        read_sse_response(response, id).await
    } else {
        let bytes = response
            .bytes()
            .await
            .map_err(|error| format!("MCP response body unreadable: {error}"))?;
        let payload: Value = serde_json::from_slice(&bytes)
            .map_err(|error| format!("MCP response was not JSON: {error}"))?;
        envelope_result(payload, id)
    }
}

/// Read the SSE stream until the response for `id` arrives. The stream is
/// event-delimited (`\n\n`); each event's `data:` line carries one JSON-RPC
/// payload, and the first one whose envelope answers our id is the response.
async fn read_sse_response(response: reqwest::Response, id: i64) -> Result<Value, String> {
    let mut stream = response.bytes_stream();
    let mut buffer = String::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| format!("MCP response stream failed: {error}"))?;
        buffer.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(separator) = buffer.find("\n\n") {
            let event: String = buffer[..separator].into();
            buffer.drain(..separator + 2);
            if let Some(result) = event_result(&event, id) {
                return result;
            }
        }
    }
    if let Some(result) = event_result(&buffer, id) {
        return result;
    }
    Err("The MCP stream ended before the response arrived".to_owned())
}

fn event_result(event: &str, id: i64) -> Option<Result<Value, String>> {
    for line in event.lines() {
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() {
            continue;
        }
        if let Ok(payload) = serde_json::from_str::<Value>(data) {
            return Some(envelope_result(payload, id));
        }
    }
    None
}

/// The JSON-RPC envelope's answer: the `error`'s message when the server
/// refused, otherwise the `result` payload.
fn envelope_result(payload: Value, id: i64) -> Result<Value, String> {
    if let Some(error) = payload.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("MCP request failed");
        return Err(message.to_owned());
    }
    if let Some(found) = payload.get("id").and_then(Value::as_i64) {
        if found != id {
            return Err(format!(
                "MCP response id {found} does not match request id {id}"
            ));
        }
    }
    payload
        .get("result")
        .cloned()
        .ok_or_else(|| "MCP response carried no result".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use shed_config::EnvSource;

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

    #[tokio::test]
    async fn a_json_login_round_trips_the_token() {
        let server = FakeMcp::json_login("jwt-from-fake").await;
        let url = server.url();
        let token = mcp_login(&streamable(&url), "secret").await;
        assert_eq!(token, Ok("jwt-from-fake".to_owned()));
        server.verify_session_and_password("secret");
    }

    #[tokio::test]
    async fn an_sse_initialize_response_is_read_off_the_stream() {
        let server = FakeMcp::sse_login("jwt-over-sse").await;
        let url = server.url();
        let token = mcp_login(&streamable(&url), "secret").await;
        assert_eq!(token, Ok("jwt-over-sse".to_owned()));
    }

    #[tokio::test]
    async fn an_error_result_is_the_failure_message() {
        let server = FakeMcp::error_login("Error: Invalid credentials").await;
        let url = server.url();
        let error = match mcp_login(&streamable(&url), "wrong").await {
            Ok(token) => panic!("the fake must refuse: {token}"),
            Err(error) => error,
        };
        assert_eq!(error, "Error: Invalid credentials");
    }

    #[tokio::test]
    async fn a_result_without_a_token_yields_the_empty_string() {
        // The caller decides what an empty token means (`api_mcp_auth`
        // answers 401); the session itself succeeded.
        let server = FakeMcp::json_login("").await;
        let url = server.url();
        let token = mcp_login(&streamable(&url), "secret").await;
        assert_eq!(token, Ok(String::new()));
    }

    #[tokio::test]
    async fn a_non_streamable_transport_is_refused_before_any_request() {
        let error = match mcp_login(&config(&[("MCTRADER_MCP_COMMAND", "server.exe")]), "x").await {
            Ok(token) => panic!("stdio must be refused: {token}"),
            Err(error) => error,
        };
        assert!(error.contains("streamable-http"), "{error}");
    }

    #[tokio::test]
    async fn an_unconfigured_block_is_refused_with_its_own_text() {
        let error = match mcp_login(&config(&[]), "x").await {
            Ok(token) => panic!("an empty block must be refused: {token}"),
            Err(error) => error,
        };
        assert!(error.contains("MCTRADER_MCP_COMMAND"), "{error}");
    }

    /// A fake streamable-http MCP server: `initialize` (JSON or SSE, with a
    /// session header), the initialized notification, and `tools/call`.
    struct FakeMcp {
        url: String,
        shutdown: Option<tokio::sync::oneshot::Sender<()>>,
        seen_session: std::sync::Arc<std::sync::Mutex<Option<String>>>,
        seen_password: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    }

    impl FakeMcp {
        async fn json_login(token: &str) -> Self {
            Self::start(Fake {
                sse: false,
                payload: token.to_owned(),
                is_error: false,
            })
            .await
        }

        async fn sse_login(token: &str) -> Self {
            Self::start(Fake {
                sse: true,
                payload: token.to_owned(),
                is_error: false,
            })
            .await
        }

        async fn error_login(message: &str) -> Self {
            Self::start(Fake {
                sse: false,
                payload: message.to_owned(),
                is_error: true,
            })
            .await
        }

        async fn start(fake: Fake) -> Self {
            let seen_session = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
            let seen_password = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
            let app = {
                let seen_session = std::sync::Arc::clone(&seen_session);
                let seen_password = std::sync::Arc::clone(&seen_password);
                axum::Router::new().route(
                    "/mcp",
                    axum::routing::post(move |request: axum::extract::Request| {
                        let seen_session = std::sync::Arc::clone(&seen_session);
                        let seen_password = std::sync::Arc::clone(&seen_password);
                        let fake = fake.clone();
                        async move { handle_mcp(request, &fake, seen_session, seen_password).await }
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
            Self {
                url,
                shutdown: Some(shutdown),
                seen_session,
                seen_password,
            }
        }

        fn url(&self) -> String {
            self.url.clone()
        }

        fn verify_session_and_password(&self, password: &str) {
            assert_eq!(
                self.seen_session
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_deref(),
                Some("fake-session"),
                "the session header must travel on later requests"
            );
            assert_eq!(
                self.seen_password
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .as_deref(),
                Some(password),
                "the login call must carry the browser's password"
            );
        }
    }

    impl Drop for FakeMcp {
        fn drop(&mut self) {
            if let Some(shutdown) = self.shutdown.take() {
                let _ = shutdown.send(());
            }
        }
    }

    #[derive(Clone)]
    struct Fake {
        sse: bool,
        payload: String,
        is_error: bool,
    }

    async fn handle_mcp(
        request: axum::extract::Request,
        fake: &Fake,
        seen_session: std::sync::Arc<std::sync::Mutex<Option<String>>>,
        seen_password: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    ) -> axum::response::Response {
        use axum::http::StatusCode;
        use axum::response::IntoResponse;

        let bytes = axum::body::to_bytes(request.into_body(), usize::MAX)
            .await
            .unwrap_or_default();
        let request_payload: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        let method = request_payload
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("");
        let id = request_payload
            .get("id")
            .and_then(Value::as_i64)
            .unwrap_or(0);

        match method {
            "initialize" => initialize_response(fake, id, seen_session),
            "tools/call" => {
                let arguments = request_payload
                    .get("params")
                    .and_then(|params| params.get("arguments"));
                *seen_password
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = arguments
                    .and_then(|args| args.get("password"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let result = if fake.is_error {
                    json!({"content": [{"type": "text", "text": fake.payload}], "isError": true})
                } else {
                    json!({"content": [{"type": "text", "text": fake.payload}]})
                };
                json_response(&json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string())
            }
            _ => StatusCode::ACCEPTED.into_response(),
        }
    }

    fn initialize_response(
        fake: &Fake,
        id: i64,
        seen_session: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    ) -> axum::response::Response {
        use axum::http::{HeaderName, HeaderValue};

        *seen_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some("fake-session".to_owned());
        let result = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "serverInfo": {"name": "fake"},
        });
        let body = json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string();
        let mut response = if fake.sse {
            sse_response(&body)
        } else {
            json_response(&body)
        };
        response.headers_mut().insert(
            HeaderName::from_static(SESSION_HEADER),
            HeaderValue::from_static("fake-session"),
        );
        response
    }

    fn json_response(body: &str) -> axum::response::Response {
        use axum::response::IntoResponse;
        (
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            body.to_owned(),
        )
            .into_response()
    }

    fn sse_response(body: &str) -> axum::response::Response {
        use axum::response::IntoResponse;
        let event = format!("event: message\ndata: {body}\n\n");
        (
            [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
            event,
        )
            .into_response()
    }
}
