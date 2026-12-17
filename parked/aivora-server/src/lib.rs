use anyhow::Result;
use aivora_core::Agent;
use aivora_provider::Message;
use axum::{
    Json, Router,
    extract::{Path, State},
    response::sse::{Event, Sse},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    convert::Infallible,
    sync::Arc,
    time::Duration,
};
use tokio::sync::{Mutex, broadcast};
use futures::stream::Stream;

/// M1 minimal server, Route B seam (NOT OpenCode v2 API).
/// Own documented API, versioned by path prefix in future:
///   GET  /health
///   POST /sessions -> {id}
///   GET  /sessions -> [id]
///   POST /sessions/:id/prompt {prompt} -> runs agent, streams via SSE
///   GET  /events -> SSE: text | tool | step | status | error
/// The UI (Rune session-view) reads Transcript from these events,
/// it does NOT talk to opencode-cli.
#[derive(Clone)]
pub struct ServerState {
    pub agent: Arc<Agent>,
    pub sessions: Arc<Mutex<HashMap<String, Vec<Message>>>>,
    pub tx: broadcast::Sender<String>,
}

#[derive(Debug, Serialize)]
pub struct Health {
    pub ok: bool,
    pub version: String,
}

#[derive(Debug, Deserialize)]
pub struct PromptRequest {
    pub prompt: String,
}

#[derive(Debug, Serialize)]
pub struct SessionCreated {
    pub id: String,
}

pub fn router(agent: Agent) -> Router {
    let (tx, _) = broadcast::channel::<String>(100);
    let state = ServerState {
        agent: Arc::new(agent),
        sessions: Arc::new(Mutex::new(HashMap::new())),
        tx,
    };
    Router::new()
        .route("/health", get(health))
        .route("/sessions", post(create_session).get(list_sessions))
        .route("/sessions/:id/prompt", post(send_prompt))
        .route("/events", get(events))
        .with_state(state)
}

async fn health() -> Json<Health> {
    Json(Health { ok: true, version: "0.2.0".into() })
}

async fn create_session(State(s): State<ServerState>) -> Json<SessionCreated> {
    let id = uuid::Uuid::new_v4().to_string();
    s.sessions.lock().await.insert(id.clone(), Vec::new());
    Json(SessionCreated { id })
}

async fn list_sessions(State(s): State<ServerState>) -> Json<Vec<String>> {
    let map = s.sessions.lock().await;
    Json(map.keys().cloned().collect())
}

async fn send_prompt(
    State(s): State<ServerState>,
    Path(id): Path<String>,
    Json(req): Json<PromptRequest>,
) -> Json<serde_json::Value> {
    let tx = s.tx.clone();
    let agent = s.agent.clone();
    let sessions = s.sessions.clone();
    let prompt = req.prompt.clone();
    let session_id = id.clone();
    tokio::spawn(async move {
        let _ = tx.send(format!("{{\"type\":\"status\",\"session\":\"{}\",\"status\":\"running\"}}", session_id));
        match agent.run(&prompt).await {
            Ok(out) => {
                {
                    let mut map = sessions.lock().await;
                    if let Some(msgs) = map.get_mut(&session_id) {
                        msgs.push(Message::user(&prompt));
                        msgs.push(Message::assistant(&out));
                    }
                }
                let _ = tx.send(serde_json::json!({"type":"text","session":session_id,"content":out}).to_string());
                let _ = tx.send(format!("{{\"type\":\"status\",\"session\":\"{}\",\"status\":\"idle\"}}", session_id));
            }
            Err(e) => {
                let _ = tx.send(serde_json::json!({"type":"error","session":session_id,"error":format!("{:#}", e)}).to_string());
            }
        }
    });
    Json(serde_json::json!({"accepted": true, "session": id}))
}

async fn events(
    State(s): State<ServerState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = s.tx.subscribe();
    let stream = tokio_stream::wrappers::BroadcastStream::new(rx).map(|msg| {
        let data = msg.unwrap_or_default();
        Ok(Event::default().data(data))
    });
    Sse::new(stream).keep_alive(
        axum::response::sse::KeepAlive::new().interval(Duration::from_secs(15)),
    )
}

pub async fn serve(agent: Agent, addr: &str) -> Result<()> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, router(agent)).await?;
    Ok(())
}
