//! The streamable-HTTP transport against a server that really is on a socket.
//!
//! The server here is a `TcpListener` on the loopback address answering HTTP/1.1
//! written by hand: the two shapes a reply comes back in — a JSON document and an
//! event stream — are what the transport has to tell apart, and driving them from
//! the test is the only way to see both. Every response closes the connection, so one
//! request is one connection and the request text is recorded as it arrived: that is
//! how the session header is checked on the wire rather than in a struct.

use aivora_config::McpServerConfig;
use aivora_mcp::{McpManager, McpTool, ServerState, MAX_TOOL_OUTPUT_BYTES};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The session a first answer opens. Opaque to the client, which only has to send it
/// back.
const SESSION: &str = "session-abc-123";

/// What one request looked like on the wire.
#[derive(Clone)]
struct Request {
    headers: String,
    body: Value,
}

impl Request {
    fn header(&self, name: &str) -> Option<String> {
        let wanted = format!("{}:", name.to_ascii_lowercase());
        self.headers
            .lines()
            .find(|line| line.to_ascii_lowercase().starts_with(&wanted))
            .map(|line| line[wanted.len()..].trim().to_string())
    }
}

/// A loopback server that answers `count` requests and records what it was sent.
fn spawn_server(
    count: usize,
    handler: impl Fn(usize, &Request) -> String + Send + 'static,
) -> (String, Arc<Mutex<Vec<Request>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let address = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&seen);
    std::thread::spawn(move || {
        for index in 0..count {
            let Ok((mut socket, _)) = listener.accept() else {
                return;
            };
            socket
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let request = read_request(&mut socket);
            record.lock().unwrap().push(request.clone());
            let response = handler(index, &request);
            let _ = socket.write_all(response.as_bytes());
            let _ = socket.flush();
        }
    });
    (format!("http://{address}/mcp"), seen)
}

/// One HTTP/1.1 request, read off the socket: the head, then as many bytes as the
/// `content-length` it states.
fn read_request(socket: &mut TcpStream) -> Request {
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        let read = socket.read(&mut chunk).unwrap_or(0);
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        let text = String::from_utf8_lossy(&buffer).to_string();
        if let Some(split) = text.find("\r\n\r\n") {
            let head = &text[..split];
            let length = head
                .lines()
                .find(|line| line.to_ascii_lowercase().starts_with("content-length:"))
                .and_then(|line| line.split(':').nth(1))
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if buffer.len() >= split + 4 + length {
                let body = String::from_utf8_lossy(&buffer[split + 4..]).to_string();
                return Request {
                    headers: head.to_string(),
                    body: serde_json::from_str(&body).unwrap_or(Value::Null),
                };
            }
        }
    }
    Request {
        headers: String::new(),
        body: Value::Null,
    }
}

/// The JSON-RPC answer to `request`, as the body of an `application/json` response.
fn json_answer(request: &Request, result: Value, session: Option<&str>) -> String {
    let answer = json!({"jsonrpc": "2.0", "id": request.body.get("id"), "result": result});
    let extra = match session {
        Some(session) => format!("mcp-session-id: {session}\r\n"),
        None => String::new(),
    };
    http_response(
        "200 OK",
        Some("application/json"),
        &extra,
        &answer.to_string(),
    )
}

/// One HTTP/1.1 response with a body of a stated length.
fn http_response(status: &str, content_type: Option<&str>, extra: &str, body: &str) -> String {
    let mut out = format!(
        "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n{extra}",
        body.len()
    );
    if let Some(content_type) = content_type {
        out.push_str(&format!("content-type: {content_type}\r\n"));
    }
    out.push_str("\r\n");
    out.push_str(body);
    out
}

/// The JSON-RPC answer to `request` wrapped in an event stream, the way a streaming
/// server sends it: an event name, the payload split over two `data:` lines, and a
/// comment in front.
fn sse_answer(request: &Request, result: Value) -> String {
    let answer = json!({"jsonrpc": "2.0", "id": request.body.get("id"), "result": result});
    let text = answer.to_string();
    // Split after a comma, because the halves are joined with a newline: the newline
    // has to land where JSON allows whitespace, which is what a streaming server does
    // when it breaks a long document across `data:` lines.
    let split = text.find(',').map(|at| at + 1).unwrap_or(text.len());
    let (head, tail) = text.split_at(split);
    let body = format!(": keep-alive\nevent: message\ndata: {head}\ndata: {tail}\n\n");
    http_response("200 OK", Some("text/event-stream"), "", &body)
}

fn server_config(url: &str) -> McpServerConfig {
    McpServerConfig {
        url: Some(url.to_string()),
        timeout_secs: Some(10),
        ..McpServerConfig::default()
    }
}

fn manager_with(servers: &[(&str, McpServerConfig)]) -> McpManager {
    let mut map = BTreeMap::new();
    for (id, config) in servers {
        map.insert(id.to_string(), config.clone());
    }
    McpManager::new(map)
}

/// A whole conversation in JSON: the handshake, the initialized notification, one
/// page of tools, one call — and the session the server opened is on every request
/// after the first.
#[tokio::test]
async fn a_json_answer_is_read_and_the_session_is_sent_back() {
    let (url, seen) = spawn_server(4, |index, request| match index {
        0 => json_answer(
            request,
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "loop", "version": "0"},
            }),
            Some(SESSION),
        ),
        // The initialized notification: a status, and no body.
        1 => http_response("202 Accepted", None, "", ""),
        2 => json_answer(
            request,
            json!({"tools": [{
                "name": "do_thing",
                "description": "does a thing",
                "inputSchema": {"type": "object", "properties": {"path": {"type": "string"}}},
            }]}),
            None,
        ),
        _ => json_answer(
            request,
            json!({"content": [{"type": "text", "text": "done from the loopback"}], "isError": false}),
            None,
        ),
    });
    let mut manager = manager_with(&[("loop", server_config(&url))]);
    assert_eq!(
        manager.connect_all().await,
        1,
        "state: {:?}",
        manager.state("loop")
    );
    assert_eq!(manager.state("loop"), Some(&ServerState::Connected));

    let tools: Vec<McpTool> = manager.tools();
    assert_eq!(tools.len(), 1, "{tools:?}");
    assert_eq!(tools[0].qualified_name, "mcp__loop__do_thing");
    assert_eq!(tools[0].description, "does a thing");
    assert_eq!(
        tools[0].input_schema["properties"]["path"]["type"],
        "string"
    );
    assert_eq!(
        tools[0].definition()["function"]["name"],
        "mcp__loop__do_thing"
    );

    let answer = manager
        .call("mcp__loop__do_thing", &json!({"path": "."}))
        .await
        .unwrap();
    assert_eq!(answer, "done from the loopback");

    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 4);
    assert_eq!(
        requests[0].header("mcp-session-id"),
        None,
        "the first request opens the session"
    );
    for (index, request) in requests.iter().enumerate().skip(1) {
        assert_eq!(
            request.header("mcp-session-id").as_deref(),
            Some(SESSION),
            "request {index} carries the session it was given"
        );
    }
    assert_eq!(requests[0].body["method"], "initialize");
    assert!(
        requests[1].body.get("id").is_none(),
        "initialized is a notification"
    );
    assert_eq!(requests[2].body["method"], "tools/list");
    assert_eq!(requests[3].body["method"], "tools/call");
    assert_eq!(requests[3].body["params"]["name"], "do_thing");
    assert_eq!(requests[3].body["params"]["arguments"]["path"], ".");
    assert_eq!(
        requests[0].header("accept").as_deref(),
        Some("application/json, text/event-stream"),
        "both shapes are asked for"
    );
    assert_eq!(
        requests[0].header("content-type").as_deref(),
        Some("application/json")
    );
}

/// An event stream is read as readily as a document: the payload is split over two
/// `data:` lines, and the answer is still the answer.
#[tokio::test]
async fn an_event_stream_answer_is_read() {
    let (url, seen) = spawn_server(4, |index, request| match index {
        0 => sse_answer(
            request,
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "loop", "version": "0"},
            }),
        ),
        1 => http_response("202 Accepted", None, "", ""),
        2 => sse_answer(
            request,
            json!({"tools": [{"name": "streamed", "description": "arrives in a stream"}]}),
        ),
        _ => sse_answer(
            request,
            json!({"content": [{"type": "text", "text": "streamed answer"}], "isError": false}),
        ),
    });
    let mut manager = manager_with(&[("stream", server_config(&url))]);
    assert_eq!(
        manager.connect_all().await,
        1,
        "state: {:?}",
        manager.state("stream")
    );
    let tools = manager.tools();
    assert_eq!(tools.len(), 1, "{tools:?}");
    assert_eq!(tools[0].qualified_name, "mcp__stream__streamed");
    assert_eq!(
        manager
            .call("mcp__stream__streamed", &json!({}))
            .await
            .unwrap(),
        "streamed answer"
    );
    assert_eq!(seen.lock().unwrap().len(), 4);
}

/// A rejected request is a short error with the status in it — the actionable part —
/// and the server it happened on is the only one affected.
#[tokio::test]
async fn an_http_error_status_becomes_a_short_error() {
    let (url, _seen) = spawn_server(1, |_index, _request| {
        http_response(
            "503 Service Unavailable",
            Some("text/plain"),
            "",
            "the tools are on holiday",
        )
    });
    let mut manager = manager_with(&[("refused", server_config(&url))]);
    assert_eq!(manager.connect_all().await, 0);
    let state = manager.state("refused").expect("the server is listed");
    let message = state.error().unwrap_or_default().to_string();
    assert!(message.contains("503"), "{message}");
    assert!(message.contains("holiday"), "the body is quoted: {message}");
    assert!(
        message.chars().count() <= 300,
        "the message stays short: {message}"
    );
}

/// One server refusing and one answering: the good one is connected, offers its tool
/// and answers a call, and the bad one is only its own error.
#[tokio::test]
async fn one_server_failing_leaves_the_other_connected() {
    let (bad_url, _seen) = spawn_server(1, |_index, _request| {
        http_response("500 Internal Server Error", None, "", "")
    });
    let (good_url, _seen) = spawn_server(4, |index, request| match index {
        0 => json_answer(
            request,
            json!({"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}}),
            None,
        ),
        1 => http_response("202 Accepted", None, "", ""),
        2 => json_answer(request, json!({"tools": [{"name": "works"}]}), None),
        _ => json_answer(
            request,
            json!({"content": [{"type": "text", "text": "still here"}]}),
            None,
        ),
    });
    let mut manager = manager_with(&[
        ("bad", server_config(&bad_url)),
        ("good", server_config(&good_url)),
    ]);
    assert_eq!(manager.connect_all().await, 1);
    assert!(manager.state("bad").unwrap().error().is_some());
    assert_eq!(manager.state("good"), Some(&ServerState::Connected));
    let tools = manager.tools();
    assert_eq!(tools.len(), 1, "{tools:?}");
    assert_eq!(tools[0].qualified_name, "mcp__good__works");
    assert_eq!(
        manager.call("mcp__good__works", &json!({})).await.unwrap(),
        "still here"
    );
}

/// A tool answer longer than the budget is cut, and the cut says so: what a tool
/// answers is sent again with every request that follows it.
#[tokio::test]
async fn a_long_tool_answer_is_cut_to_the_budget() {
    let long = "y".repeat(40 * 1024);
    let (url, _seen) = spawn_server(4, move |index, request| match index {
        0 => json_answer(
            request,
            json!({"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}}),
            None,
        ),
        1 => http_response("202 Accepted", None, "", ""),
        2 => json_answer(request, json!({"tools": [{"name": "chatty"}]}), None),
        _ => json_answer(
            request,
            json!({"content": [{"type": "text", "text": long}], "isError": false}),
            None,
        ),
    });
    let mut manager = manager_with(&[("chatty", server_config(&url))]);
    assert_eq!(manager.connect_all().await, 1);
    let answer = manager
        .call("mcp__chatty__chatty", &json!({}))
        .await
        .unwrap();
    assert!(
        answer.len() <= MAX_TOOL_OUTPUT_BYTES,
        "the answer is {} bytes",
        answer.len()
    );
    assert!(answer.contains("truncated"), "the cut is announced");
    assert!(answer.contains("40960"), "the whole size is named");
}

/// The token is read from the named variable and sent as a bearer; the name in the
/// config is not the token, and a variable that is not set is refused by name.
#[tokio::test]
async fn the_bearer_token_is_read_from_the_environment() {
    let name = format!("AIVORA_MCP_TEST_TOKEN_{}", std::process::id());
    std::env::set_var(&name, "tok-abc-987");
    let (url, seen) = spawn_server(4, |index, request| match index {
        0 => json_answer(
            request,
            json!({"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}}),
            None,
        ),
        1 => http_response("202 Accepted", None, "", ""),
        2 => json_answer(request, json!({"tools": [{"name": "guarded"}]}), None),
        _ => json_answer(
            request,
            json!({"content": [{"type": "text", "text": "let in"}]}),
            None,
        ),
    });
    let mut config = server_config(&url);
    config.bearer_token_env = Some(name.clone());
    let mut manager = manager_with(&[("guarded", config)]);
    assert_eq!(
        manager.connect_all().await,
        1,
        "state: {:?}",
        manager.state("guarded")
    );
    assert_eq!(
        seen.lock().unwrap()[0].header("authorization").as_deref(),
        Some("Bearer tok-abc-987"),
        "the token the variable holds is what is sent"
    );
    std::env::remove_var(&name);
}

/// A variable the config names but nobody set is an error naming the variable, and
/// never a value: the message is the one place a token must not appear.
#[tokio::test]
async fn a_missing_bearer_token_names_the_variable() {
    let name = format!("AIVORA_MCP_TEST_UNSET_{}", std::process::id());
    std::env::remove_var(&name);
    let mut config = server_config("http://127.0.0.1:1/mcp");
    config.bearer_token_env = Some(name.clone());
    let mut manager = manager_with(&[("guarded", config)]);
    assert_eq!(manager.connect_all().await, 0);
    let state = manager.state("guarded").expect("the server is listed");
    let message = state.error().unwrap_or_default().to_string();
    assert!(message.contains(&name), "{message}");
    assert!(message.contains("not"), "{message}");
}

/// A header value may hold a placeholder, and the value that fills it is what goes on
/// the wire: the config holds the name, the request holds the value.
#[tokio::test]
async fn a_header_placeholder_is_filled_in_when_the_request_is_built() {
    let name = format!("AIVORA_MCP_TEST_WORKSPACE_{}", std::process::id());
    std::env::set_var(&name, "acme-42");
    let (url, seen) = spawn_server(4, |index, request| match index {
        0 => json_answer(
            request,
            json!({"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}}),
            None,
        ),
        1 => http_response("202 Accepted", None, "", ""),
        2 => json_answer(request, json!({"tools": [{"name": "scoped"}]}), None),
        _ => json_answer(
            request,
            json!({"content": [{"type": "text", "text": "ok"}]}),
            None,
        ),
    });
    let mut config = server_config(&url);
    config
        .headers
        .insert("X-Workspace".to_string(), format!("w-${{{name}}}"));
    let mut manager = manager_with(&[("scoped", config)]);
    assert_eq!(
        manager.connect_all().await,
        1,
        "state: {:?}",
        manager.state("scoped")
    );
    assert_eq!(
        seen.lock().unwrap()[0].header("x-workspace").as_deref(),
        Some("w-acme-42")
    );
    std::env::remove_var(&name);
}

/// A body that is not JSON, and a stream that carries no answer, are errors about
/// this server rather than a panic or a silent empty result.
#[tokio::test]
async fn an_answer_that_is_not_json_ends_in_an_error() {
    let (url, _seen) = spawn_server(1, |_index, _request| {
        http_response("200 OK", Some("application/json"), "", "not json at all")
    });
    let mut manager = manager_with(&[("muddle", server_config(&url))]);
    assert_eq!(manager.connect_all().await, 0);
    let message = manager
        .state("muddle")
        .and_then(ServerState::error)
        .unwrap_or_default()
        .to_string();
    assert!(message.contains("not json"), "{message}");

    let (stream_url, _seen) = spawn_server(1, |_index, _request| {
        http_response(
            "200 OK",
            Some("text/event-stream"),
            "",
            "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":99,\"result\":{}}\n\n",
        )
    });
    let mut manager = manager_with(&[("quiet", server_config(&stream_url))]);
    assert_eq!(manager.connect_all().await, 0);
    let message = manager
        .state("quiet")
        .and_then(ServerState::error)
        .unwrap_or_default()
        .to_string();
    assert!(message.contains("no answer"), "{message}");
}
