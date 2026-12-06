//! Scripted model APIs for the tests: each request is recorded and answered with the next scripted response.

#![allow(dead_code)]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use serde_json::{Value, json};

#[derive(Clone)]
pub struct Scripted {
    pub status: u16,
    pub content_type: &'static str,
    pub body: String,
}

#[derive(Clone, Default)]
pub struct Recorded {
    pub bodies: Arc<Mutex<Vec<Value>>>,
    pub headers: Arc<Mutex<Vec<HeaderMap>>>,
}

pub struct Fake {
    pub base: String,
    pub recorded: Recorded,
}

impl Fake {
    pub fn bodies(&self) -> Vec<Value> {
        self.recorded.bodies.lock().unwrap().clone()
    }

    pub fn header(&self, request: usize, name: &str) -> Option<String> {
        let headers = self.recorded.headers.lock().unwrap();
        headers.get(request)?.get(name)?.to_str().ok().map(str::to_string)
    }
}

type Queue = Arc<Mutex<VecDeque<Scripted>>>;

pub async fn fake(path: &'static str, script: Vec<Scripted>) -> Fake {
    let queue: Queue = Arc::new(Mutex::new(script.into_iter().collect()));
    let recorded = Recorded::default();
    let app = Router::new()
        .route(
            path,
            post(|State((queue, rec)): State<(Queue, Recorded)>, headers: HeaderMap, body: Bytes| async move {
                rec.bodies.lock().unwrap().push(serde_json::from_slice(&body).unwrap_or(Value::Null));
                rec.headers.lock().unwrap().push(headers);
                let next = queue.lock().unwrap().pop_front();
                match next {
                    Some(s) => (StatusCode::from_u16(s.status).unwrap(), [("content-type", s.content_type)], s.body)
                        .into_response(),
                    None => (StatusCode::INTERNAL_SERVER_ERROR, "no more scripted responses").into_response(),
                }
            }),
        )
        .with_state((queue, recorded.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Fake { base: format!("http://{addr}"), recorded }
}

/// A server that answers GET *path* with *body* and POST *post_path* with the scripted responses.
pub async fn fake_with_get(
    get_path: &'static str,
    body: Value,
    post_path: &'static str,
    script: Vec<Scripted>,
) -> Fake {
    let queue: Queue = Arc::new(Mutex::new(script.into_iter().collect()));
    let recorded = Recorded::default();
    let app = Router::new()
        .route(get_path, axum::routing::get(move || async move { axum::Json(body.clone()) }))
        .route(
            post_path,
            post(|State((queue, rec)): State<(Queue, Recorded)>, headers: HeaderMap, body: Bytes| async move {
                rec.bodies.lock().unwrap().push(serde_json::from_slice(&body).unwrap_or(Value::Null));
                rec.headers.lock().unwrap().push(headers);
                let next = queue.lock().unwrap().pop_front();
                match next {
                    Some(s) => (StatusCode::from_u16(s.status).unwrap(), [("content-type", s.content_type)], s.body)
                        .into_response(),
                    None => (StatusCode::INTERNAL_SERVER_ERROR, "no more scripted responses").into_response(),
                }
            }),
        )
        .with_state((queue, recorded.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Fake { base: format!("http://{addr}"), recorded }
}

pub fn sse(events: &[Value]) -> Scripted {
    let body: String =
        events.iter().map(|e| format!("event: {}\ndata: {}\n\n", e["type"].as_str().unwrap_or("message"), e)).collect();
    Scripted { status: 200, content_type: "text/event-stream", body }
}

pub fn chat_sse(chunks: &[Value]) -> Scripted {
    let mut body: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    body.push_str("data: [DONE]\n\n");
    Scripted { status: 200, content_type: "text/event-stream", body }
}

pub fn error(status: u16, body: Value) -> Scripted {
    Scripted { status, content_type: "application/json", body: body.to_string() }
}

pub fn responses_call(call_id: &str, command: &str, timeout: Option<u64>) -> Scripted {
    let mut args = json!({"command": command, "description": "Run a test command"});
    if let Some(t) = timeout {
        args["timeout_s"] = json!(t);
    }
    sse(&[
        json!({"type": "response.output_item.done", "output_index": 0, "item": {
            "type": "function_call", "id": format!("fc_{call_id}"), "call_id": call_id, "name": "bash",
            "arguments": args.to_string()}}),
        json!({"type": "response.completed", "response": {"status": "completed", "model": "gpt-6.1-sol",
            "usage": {"input_tokens": 1000, "input_tokens_details": {"cached_tokens": 400}, "output_tokens": 50}}}),
    ])
}

pub fn responses_reply(text: &str) -> Scripted {
    sse(&[
        json!({"type": "response.output_text.delta", "delta": text}),
        json!({"type": "response.output_item.done", "output_index": 0, "item": {
            "type": "message", "id": "msg_1", "role": "assistant", "content": [{"type": "output_text", "text": text}]}}),
        json!({"type": "response.completed", "response": {"status": "completed",
            "usage": {"input_tokens": 1200, "input_tokens_details": {"cached_tokens": 1000}, "output_tokens": 10}}}),
    ])
}
