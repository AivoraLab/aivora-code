//! JSON-RPC 2.0: what goes out, what is read back, and the two decoders a reply
//! can arrive in.
//!
//! A server's stdout is not a clean channel. MCP servers print log lines there,
//! and a server is free to answer with an id nobody asked about; so the reader
//! here takes lines, keeps the one that parses as a JSON object carrying our id,
//! and drops everything else. A log line then costs one parse rather than the
//! session.
//!
//! Lines are the frame on the pipe transport, and a line that is cut in the middle
//! is an error rather than something to hand to a parser: a half-written object
//! that happened to parse would answer the wrong request.

use anyhow::{anyhow, bail, Context, Result};
use std::future::Future;
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt};

/// The protocol revision this client asks for. A server that knows a different one
/// answers with its own and the conversation continues: the three methods here —
/// `initialize`, `tools/list`, `tools/call` — are the same in every revision that
/// has tools, and refusing a mismatch would lock out a server over a date.
pub const PROTOCOL_VERSION: &str = "2025-06-18";

/// The `clientInfo` name a server sees. The product's name, not a build's.
pub(crate) const CLIENT_NAME: &str = "aivora";

/// Budget for one request of the handshake: `initialize` and each `tools/list`
/// page.
///
/// Half a minute, not five seconds, because a stdio server is often a launcher that
/// fetches its own package the first time it runs, and that first run is the one a
/// user judges the product by. A config that knows its server needs longer says so
/// with `timeout_secs`.
pub(crate) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

/// Budget for one `tools/call`.
///
/// Larger than the handshake because this runs the server's actual work — a query,
/// a fetch, a file walk — while the handshake only exchanges a few hundred bytes.
pub(crate) const CALL_TIMEOUT: Duration = Duration::from_secs(60);

/// One request, as the JSON-RPC object that goes on the wire.
pub(crate) fn request_json(id: i64, method: &str, params: serde_json::Value) -> Result<String> {
    let mut request = serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method});
    if !params.is_null() {
        request["params"] = params;
    }
    Ok(serde_json::to_string(&request)?)
}

/// One request as a line: [`request_json`] and the newline that ends the frame.
pub(crate) fn request_line(id: i64, method: &str, params: serde_json::Value) -> Result<String> {
    let mut line = request_json(id, method, params)?;
    line.push('\n');
    Ok(line)
}

/// One notification as a line: no `id`, so the server answers with nothing.
pub(crate) fn notification_line(method: &str, params: serde_json::Value) -> Result<String> {
    let mut note = serde_json::json!({"jsonrpc": "2.0", "method": method});
    if !params.is_null() {
        note["params"] = params;
    }
    let mut line = serde_json::to_string(&note)?;
    line.push('\n');
    Ok(line)
}

/// One notification as the body of a request: no `id` and no newline.
pub(crate) fn notification_json(method: &str, params: serde_json::Value) -> Result<String> {
    let mut note = serde_json::json!({"jsonrpc": "2.0", "method": method});
    if !params.is_null() {
        note["params"] = params;
    }
    Ok(serde_json::to_string(&note)?)
}

/// Read framed replies until one carries `id`, and answer its `result`.
///
/// Three things are dropped rather than reported: a line that is not JSON (a log
/// line the server printed on the same stream), a JSON object whose `id` is not
/// ours (a notification, or an answer to a request this client did not make), and
/// a blank line. Everything else — the stream ending, a line cut in the middle, an
/// `error` object — is an error, because there is nothing after it that would make
/// waiting longer useful.
pub(crate) async fn read_reply<R>(reader: &mut R, id: i64) -> Result<serde_json::Value>
where
    R: AsyncBufRead + Unpin,
{
    let mut line: Vec<u8> = Vec::new();
    loop {
        line.clear();
        let read = reader
            .read_until(b'\n', &mut line)
            .await
            .context("read the server's answer")?;
        if read == 0 {
            bail!("the server closed its output before answering request {id}");
        }
        if line.last() != Some(&b'\n') {
            bail!(
                "the server closed its output in the middle of a line, so the answer to request \
                 {id} never arrived whole"
            );
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches(['\r', '\n']);
        if text.trim().is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
            // Not JSON: the server's own log, printed on the channel the protocol
            // shares with it.
            continue;
        };
        if value.get("id").and_then(serde_json::Value::as_i64) != Some(id) {
            continue;
        }
        return reply_body(value);
    }
}

/// The `result` of a reply, or the error the server sent instead.
fn reply_body(value: serde_json::Value) -> Result<serde_json::Value> {
    if let Some(error) = value.get("error") {
        let code = error
            .get("code")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0);
        let message = error
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("no message");
        bail!("the server answered with error {code}: {message}");
    }
    Ok(value
        .get("result")
        .cloned()
        .unwrap_or(serde_json::Value::Null))
}

/// Run one reply-read under its budget.
///
/// The phase is in the message because a hang has to be reported as the step that
/// hung: "the server did not answer" leaves the reader guessing which of three
/// requests is stuck, and on a stdio server the answer to that decides whether the
/// child is broken or the server is merely slow.
pub(crate) async fn with_timeout<T>(
    budget: Duration,
    phase: &str,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    match tokio::time::timeout(budget, work).await {
        Ok(result) => result,
        Err(_) => Err(anyhow!(
            "{phase} timed out after {budget:?}: the server did not answer within its budget. \
             Raise `timeout_secs` for this server, or check that the server is working"
        )),
    }
}

/// The `data` payloads of one event-stream body, in order.
///
/// A streamable-HTTP server may answer with a JSON document or with an event
/// stream carrying it. When it answers with a stream, the reply is one event whose
/// `data` is the JSON; an `event: message` line in front of it names the kind of
/// event and is not part of the payload, and a line beginning with `:` is a comment
/// (a keep-alive, usually). A payload split over several `data:` lines is joined
/// with a newline, which is how the format carries a document that has newlines of
/// its own.
pub(crate) fn sse_payloads(body: &str) -> Vec<String> {
    let mut payloads: Vec<String> = Vec::new();
    let mut data: Vec<&str> = Vec::new();
    for line in body.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() {
            if !data.is_empty() {
                payloads.push(data.join("\n"));
                data.clear();
            }
            continue;
        }
        if line.starts_with(':') {
            continue;
        }
        let Some((field, rest)) = line.split_once(':') else {
            continue;
        };
        let rest = rest.strip_prefix(' ').unwrap_or(rest);
        // `event:`, `id:` and `retry:` are the stream's own bookkeeping, and the
        // protocol this carries is entirely inside `data:`.
        if field == "data" {
            data.push(rest);
        }
    }
    if !data.is_empty() {
        payloads.push(data.join("\n"));
    }
    payloads
}

/// The reply to `id` carried by an event-stream body, when the stream holds one.
pub(crate) fn sse_reply(body: &str, id: i64) -> Option<Result<serde_json::Value>> {
    for payload in sse_payloads(body) {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&payload) else {
            continue;
        };
        if value.get("id").and_then(serde_json::Value::as_i64) == Some(id) {
            return Some(reply_body(value));
        }
    }
    None
}

/// The reply to `id` carried by a JSON body.
pub(crate) fn json_reply(body: &str, id: i64) -> Result<serde_json::Value> {
    let value: serde_json::Value = serde_json::from_str(body).map_err(|error| {
        anyhow!(
            "the answer is not JSON ({error}); the first 200 bytes of it are {:?}",
            head(body, 200)
        )
    })?;
    if value.get("id").and_then(serde_json::Value::as_i64) != Some(id) {
        bail!("the server answered request {id} with an answer carrying another id");
    }
    reply_body(value)
}

/// The first `limit` characters of `text`, for an error message that has to quote
/// what a server sent without pasting all of it.
pub(crate) fn head(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let cut: String = text.chars().take(limit).collect();
    format!("{cut}...")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::{duplex, AsyncWriteExt, BufReader};

    /// A request is one line, and its id and method are on it.
    #[test]
    fn a_request_is_one_line_carrying_its_id_and_method() {
        let line = request_line(7, "tools/list", json!({"cursor": "abc"})).unwrap();
        assert!(line.ends_with('\n'), "{line:?}");
        assert_eq!(line.matches('\n').count(), 1, "{line:?}");
        let value: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(value["jsonrpc"], "2.0");
        assert_eq!(value["id"], 7);
        assert_eq!(value["method"], "tools/list");
        assert_eq!(value["params"]["cursor"], "abc");
    }

    /// A notification carries no id, so the server cannot answer it.
    #[test]
    fn a_notification_carries_no_id() {
        let line = notification_line("notifications/initialized", json!({})).unwrap();
        let value: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
        assert!(value.get("id").is_none(), "{line}");
        assert_eq!(value["method"], "notifications/initialized");
    }

    /// The pair of in-memory pipes the framing is tested on: a writer a test drives
    /// and the reader the client would read a child's stdout with.
    fn pipe() -> (tokio::io::DuplexStream, BufReader<tokio::io::DuplexStream>) {
        let (writer, reader) = duplex(4096);
        (writer, BufReader::new(reader))
    }

    /// A server prints its log on the same stream as its answers. The answer after
    /// the log is the one that is read, and the log costs nothing but a parse.
    #[tokio::test]
    async fn a_log_line_the_server_printed_is_skipped() {
        let (mut writer, mut reader) = pipe();
        let write = tokio::spawn(async move {
            writer
                .write_all(b"starting up, listening on stdio\n")
                .await
                .unwrap();
            writer
                .write_all(b"{\"note\":\"not a reply\"}\n")
                .await
                .unwrap();
            writer
                .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":4,\"result\":{\"tools\":[]}}\n")
                .await
                .unwrap();
        });
        let reply = read_reply(&mut reader, 4).await.unwrap();
        assert_eq!(reply["tools"], json!([]));
        write.await.unwrap();
    }

    /// An answer carrying another id is not ours — a notification, or a reply to a
    /// request this client never made — so the reader keeps waiting for its own.
    #[tokio::test]
    async fn a_reply_with_another_id_is_not_taken() {
        let (mut writer, mut reader) = pipe();
        tokio::spawn(async move {
            writer
                .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":\"the wrong one\"}\n")
                .await
                .unwrap();
            writer
                .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":\"the right one\"}\n")
                .await
                .unwrap();
        });
        let reply = read_reply(&mut reader, 2).await.unwrap();
        assert_eq!(reply, json!("the right one"));
    }

    /// A server that says nothing is a timeout at the step that hung, not a wait
    /// that never ends.
    #[tokio::test]
    async fn a_silent_server_times_out_and_the_message_names_the_step() {
        let (_writer, mut reader) = pipe();
        let error = with_timeout(
            Duration::from_millis(50),
            "initialize to mcp server `slow`",
            read_reply(&mut reader, 1),
        )
        .await
        .unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("initialize"), "{message}");
        assert!(message.contains("timed out"), "{message}");
    }

    /// A line cut off by the stream ending is an error: half an object that happened
    /// to parse would answer the wrong request.
    #[tokio::test]
    async fn a_line_cut_in_the_middle_is_an_error() {
        let (mut writer, mut reader) = pipe();
        writer
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":9,\"res")
            .await
            .unwrap();
        drop(writer);
        let error = read_reply(&mut reader, 9).await.unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("middle of a line"), "{message}");
    }

    /// A stream that ends without an answer says so, and names the request.
    #[tokio::test]
    async fn an_output_that_ends_before_the_answer_is_an_error() {
        let (mut writer, mut reader) = pipe();
        writer.write_all(b"bye\n").await.unwrap();
        drop(writer);
        let error = read_reply(&mut reader, 3).await.unwrap_err();
        assert!(format!("{error:#}").contains("request 3"), "{error:#}");
    }

    /// An `error` object is the server's answer, and its code and message are what
    /// the caller gets to see.
    #[tokio::test]
    async fn an_error_object_becomes_the_error() {
        let (mut writer, mut reader) = pipe();
        writer
            .write_all(
                b"{\"jsonrpc\":\"2.0\",\"id\":5,\"error\":{\"code\":-32601,\"message\":\"no such \
                  method\"}}\n",
            )
            .await
            .unwrap();
        let error = read_reply(&mut reader, 5).await.unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("-32601"), "{message}");
        assert!(message.contains("no such method"), "{message}");
    }

    /// A trailing CR — a server written for Windows line endings — is not part of
    /// the JSON, and neither is the newline the frame ends with.
    #[tokio::test]
    async fn a_carriage_return_at_the_end_of_the_line_is_trimmed() {
        let (mut writer, mut reader) = pipe();
        writer
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":6,\"result\":{\"ok\":true}}\r\n")
            .await
            .unwrap();
        let reply = read_reply(&mut reader, 6).await.unwrap();
        assert_eq!(reply["ok"], json!(true));
    }

    /// An event stream carries its payload in `data:` lines; the payload is split
    /// across several of them, and the event's name and the comments between events
    /// are not part of it.
    #[test]
    fn an_event_stream_payload_is_gathered_and_joined() {
        let body = ": keep-alive\n\
                    event: message\n\
                    data: {\"jsonrpc\":\"2.0\",\"id\":1,\n\
                    data: \"result\":{\"tools\":[]}}\n\
                    \n\
                    event: message\n\
                    data: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[{\"name\":\"x\"}]}}\n\
                    \n";
        let payloads = sse_payloads(body);
        assert_eq!(payloads.len(), 2, "{payloads:?}");
        assert!(payloads[0].contains("\"id\":1"), "{payloads:?}");
        let reply = sse_reply(body, 2).unwrap().unwrap();
        assert_eq!(reply["tools"][0]["name"], json!("x"));
    }

    /// A stream that carries no answer to this request is not an answer, and the
    /// caller has to be told rather than handed the first event it saw.
    #[test]
    fn an_event_stream_with_no_matching_id_has_no_reply() {
        let body = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":99,\"result\":null}\n\n";
        assert!(sse_reply(body, 1).is_none());
    }

    /// A JSON answer with another id is refused rather than used: it is not the
    /// answer to this request.
    #[test]
    fn a_json_answer_carrying_another_id_is_refused() {
        let error = json_reply("{\"jsonrpc\":\"2.0\",\"id\":8,\"result\":null}", 2).unwrap_err();
        assert!(format!("{error:#}").contains("another id"), "{error:#}");
    }
}
