//! A server reached over streamable HTTP.
//!
//! One POST carries one JSON-RPC message. The answer comes back in one of two
//! shapes and both are read here: a JSON document, or an event stream holding it. A
//! server that answers a notification says so with a status and no body.
//!
//! The session a server opens on its first answer — `Mcp-Session-Id` — is kept and
//! sent with every request after it, because a server that issued one expects the
//! conversation to continue under it, and a request without it is a request the
//! server may treat as a new conversation.
//!
//! The token is the one thing here that must not leave. It is read from the
//! environment when the connection is opened, held in a field that is never
//! printed, and every message that could carry it — a transport error, which quotes
//! the request it tried, or a body a server echoed back — goes through
//! [`HttpTransport::scrub`] first.

use crate::manager::Shutdown;
use crate::protocol::{self, head};
use aivora_config::expand_env_placeholders;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;

/// The header a streamable-HTTP server opens a session with.
const SESSION_HEADER: &str = "Mcp-Session-Id";

pub(crate) struct HttpTransport {
    id: String,
    client: reqwest::Client,
    url: String,
    headers: Vec<(String, String)>,
    /// The token, held for the life of the connection and never written out.
    token: Option<String>,
    session_id: Option<String>,
    next_id: i64,
}

impl HttpTransport {
    /// Prepare a connection: expand the placeholders in the URL and the headers,
    /// and read the token.
    ///
    /// The placeholders are filled in here, once, rather than per request, so a
    /// variable that is not set is an error at connect time — with the server and
    /// the header named — instead of a failure in the middle of a call.
    pub(crate) fn new(
        id: &str,
        url: &str,
        headers: &BTreeMap<String, String>,
        bearer_token_env: &str,
    ) -> Result<Self> {
        let url = expand_env_placeholders(url, &format!("mcp server {id:?} url"))
            .with_context(|| format!("mcp server {id:?}: cannot build its url"))?;
        if !url.starts_with("http://") && !url.starts_with("https://") {
            bail!(
                "mcp server {id:?}: url = {:?} is neither http:// nor https://; a streamable-HTTP \
                 server is reached over one of those",
                head(&url, 80)
            );
        }
        let mut expanded = Vec::with_capacity(headers.len());
        for (name, value) in headers {
            let value =
                expand_env_placeholders(value, &format!("mcp server {id:?} header {name:?}"))
                    .with_context(|| format!("mcp server {id:?}: cannot build header {name:?}"))?;
            expanded.push((name.clone(), value));
        }
        let token = match bearer_token_env.trim() {
            "" => None,
            name => match std::env::var(name) {
                // The name only: a message is the one place a token must not appear,
                // and this one is about the token being there.
                Ok(token) if token.is_empty() => bail!(
                    "mcp server {id:?}: bearer_token_env names {name}, and that variable is \
                     empty. Set it to the token, or remove bearer_token_env if this server \
                     needs none"
                ),
                Ok(token) => Some(token),
                Err(_) => bail!(
                    "mcp server {id:?}: bearer_token_env names {name}, and that variable is not \
                     set. Set it to the token, or remove bearer_token_env if this server needs \
                     none"
                ),
            },
        };
        Ok(Self {
            id: id.to_string(),
            client: reqwest::Client::new(),
            url,
            headers: expanded,
            token,
            session_id: None,
            next_id: 0,
        })
    }

    /// One request, answered within `budget`.
    pub(crate) async fn request(
        &mut self,
        method: &str,
        params: Value,
        budget: Duration,
    ) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        let body = protocol::request_json(id, method, params)?;
        self.exchange(&body, Some(id), budget)
            .await
            .with_context(|| format!("{method} to mcp server {:?}", self.id))
    }

    /// One notification: POSTed, and the status is the whole answer.
    pub(crate) async fn notify(
        &mut self,
        method: &str,
        params: Value,
        budget: Duration,
    ) -> Result<()> {
        let body = protocol::notification_json(method, params)?;
        self.exchange(&body, None, budget).await.map(|_| ())
    }

    /// End the conversation, when the server gave us a session to end.
    ///
    /// Nothing is running on this side — an endpoint is not a process — so the
    /// answer is always [`Shutdown::Nothing`]. The `DELETE` is the polite half: a
    /// server that keeps state under the session id can drop it now instead of
    /// waiting for it to time out, and a server that does not understand the method
    /// says so, which is not worth reporting on the way out.
    pub(crate) async fn shutdown(&mut self) -> Shutdown {
        let Some(session) = self.session_id.take() else {
            return Shutdown::Nothing;
        };
        let mut request = self
            .client
            .delete(&self.url)
            .header(SESSION_HEADER, session);
        if let Some(token) = &self.token {
            request = request.bearer_auth(token);
        }
        let _ = tokio::time::timeout(Duration::from_secs(2), request.send()).await;
        Shutdown::Nothing
    }

    /// One POST, and the reply read out of whichever shape it came back in.
    async fn exchange(&mut self, body: &str, id: Option<i64>, budget: Duration) -> Result<Value> {
        let mut request = self
            .client
            .post(&self.url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            // Both are asked for: a server picks the one it would rather answer
            // with, and a server that streams announces that by the content type it
            // sends back.
            .header(
                reqwest::header::ACCEPT,
                "application/json, text/event-stream",
            )
            .body(body.to_string());
        for (name, value) in &self.headers {
            request = request.header(name, value);
        }
        if let Some(token) = &self.token {
            request = request.bearer_auth(token);
        }
        if let Some(session) = &self.session_id {
            request = request.header(SESSION_HEADER, session);
        }

        let response = match tokio::time::timeout(budget, request.send()).await {
            Ok(Ok(response)) => response,
            Ok(Err(error)) => {
                // The chain and not the outer sentence: the HTTP client's own
                // message is "error sending request for url (...)", and the reason
                // — a refused connection, a name that does not resolve, a
                // certificate nobody signed — is the line below it. Scrubbed whole,
                // because the client quotes the request it tried.
                return Err(anyhow!(
                    "mcp server {:?} is unreachable: {}",
                    self.id,
                    self.scrub(&format!("{error:#}"))
                ));
            }
            Err(_) => bail!("mcp server {:?} did not answer within {budget:?}", self.id),
        };

        // Kept before the body is read, because the status is what decides whether
        // there is a body worth reading and the header is on this response either
        // way.
        if let Some(session) = response
            .headers()
            .get(SESSION_HEADER)
            .and_then(|value| value.to_str().ok())
            .filter(|value| !value.is_empty())
        {
            self.session_id = Some(session.to_string());
        }
        let status = response.status();
        let streaming = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(|value| value.to_ascii_lowercase().contains("text/event-stream"))
            .unwrap_or(false);

        let body = match tokio::time::timeout(budget, response.text()).await {
            Ok(Ok(body)) => body,
            Ok(Err(error)) => {
                // Whole chain, for the reason the send above gives: the outer
                // sentence is that the body stopped, the cause is why.
                return Err(anyhow!(
                    "mcp server {:?} broke off its answer: {}",
                    self.id,
                    self.scrub(&format!("{error:#}"))
                ));
            }
            Err(_) => bail!(
                "mcp server {:?} sent its answer too slowly to be read within {budget:?}",
                self.id
            ),
        };

        if !status.is_success() {
            // Short on purpose: the status is the actionable part, and the body of
            // a rejected request is a page of HTML as often as it is a sentence.
            let detail = self.scrub(&head(body.trim(), 200));
            return Err(if detail.is_empty() {
                anyhow!("mcp server {:?} answered HTTP {status}", self.id)
            } else {
                anyhow!("mcp server {:?} answered HTTP {status}: {detail}", self.id)
            });
        }
        let Some(id) = id else {
            // A notification: the status was the answer.
            return Ok(Value::Null);
        };
        if streaming {
            return match protocol::sse_reply(&body, id) {
                Some(reply) => reply.map_err(|error| {
                    anyhow!(
                        "mcp server {:?}: {}",
                        self.id,
                        self.scrub(&format!("{error:#}"))
                    )
                }),
                None => Err(anyhow!(
                    "mcp server {:?} sent an event stream with no answer to request {id}",
                    self.id
                )),
            };
        }
        if body.trim().is_empty() {
            bail!(
                "mcp server {:?} answered request {id} with an empty body and no error status",
                self.id
            );
        }
        protocol::json_reply(&body, id).map_err(|error| {
            anyhow!(
                "mcp server {:?}: {}",
                self.id,
                self.scrub(&format!("{error:#}"))
            )
        })
    }

    /// Take the token out of any text on its way to a caller.
    ///
    /// Two passes, because there are two ways it can arrive: this crate never puts
    /// the token into a message, but the HTTP client quotes the request it tried in
    /// its own error text, and a server can echo a header back in the body of a
    /// refusal. The second pass hides anything behind a `Bearer` scheme whether or
    /// not it is a token this crate knows, which covers a value that arrived from
    /// somewhere else.
    fn scrub(&self, text: &str) -> String {
        let mut out = text.to_string();
        if let Some(token) = &self.token {
            if !token.is_empty() {
                out = out.replace(token.as_str(), "<redacted>");
            }
        }
        let mut scrubbed = String::with_capacity(out.len());
        let mut rest = out.as_str();
        while let Some(at) = rest.find("Bearer ") {
            scrubbed.push_str(&rest[..at]);
            scrubbed.push_str("Bearer <redacted>");
            let after = &rest[at + "Bearer ".len()..];
            let end = after
                .find(|ch: char| ch.is_whitespace() || ch == '"' || ch == '\'')
                .unwrap_or(after.len());
            rest = &after[end..];
        }
        scrubbed.push_str(rest);
        scrubbed
    }
}
