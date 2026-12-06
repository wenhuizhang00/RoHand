//! HTTP for the providers: one POST, then either a server-sent-events stream or a JSON body. Every wait can be cut
//! short by the cancellation token (a dropped request closes its connection) and is bounded by the idle timeout.

use std::pin::Pin;
use std::time::Duration;

use futures_util::{Stream, StreamExt};
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, RETRY_AFTER};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::CallError;

pub enum Body {
    Sse(SseReader),
    Json(Value),
}

/// Server-sent events assembled from a byte stream: `(event name, data)` per event.
pub struct SseReader {
    stream: Pin<Box<dyn Stream<Item = Result<Vec<u8>, String>> + Send>>,
    buf: Vec<u8>,
    event: Option<String>,
    data: Vec<String>,
    idle: Duration,
    done: bool,
}

impl SseReader {
    pub fn new(resp: reqwest::Response, idle: Duration) -> SseReader {
        let stream = resp.bytes_stream().map(|r| r.map(|b| b.to_vec()).map_err(|e| e.to_string()));
        SseReader::from_stream(Box::pin(stream), idle)
    }

    pub fn from_stream(
        stream: Pin<Box<dyn Stream<Item = Result<Vec<u8>, String>> + Send>>,
        idle: Duration,
    ) -> SseReader {
        SseReader { stream, buf: Vec::new(), event: None, data: Vec::new(), idle, done: false }
    }

    /// The next event, or None at the end of the stream.
    pub async fn next(&mut self, cancel: &CancellationToken) -> Result<Option<(Option<String>, String)>, CallError> {
        loop {
            while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
                let raw: Vec<u8> = self.buf.drain(..=pos).collect();
                let line = String::from_utf8_lossy(&raw);
                let line = line.trim_end_matches(['\r', '\n']);
                if line.is_empty() {
                    if !self.data.is_empty() {
                        let data = std::mem::take(&mut self.data).join("\n");
                        return Ok(Some((self.event.take(), data)));
                    }
                    self.event = None;
                    continue;
                }
                if line.starts_with(':') {
                    continue;
                }
                let (field, value) = match line.split_once(':') {
                    Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
                    None => (line, ""),
                };
                match field {
                    "event" => self.event = Some(value.to_string()),
                    "data" => self.data.push(value.to_string()),
                    _ => {}
                }
            }
            if self.done {
                if !self.buf.is_empty() {
                    self.buf.push(b'\n');
                    continue;
                }
                if !self.data.is_empty() {
                    let data = std::mem::take(&mut self.data).join("\n");
                    return Ok(Some((self.event.take(), data)));
                }
                return Ok(None);
            }
            let chunk = tokio::select! {
                _ = cancel.cancelled() => return Err(CallError::Cancelled),
                r = tokio::time::timeout(self.idle, self.stream.next()) => r,
            };
            match chunk {
                Err(_) => {
                    return Err(CallError::Interrupted(format!(
                        "no data from the service for {}s",
                        self.idle.as_secs()
                    )));
                }
                Ok(None) => self.done = true,
                Ok(Some(Err(e))) => return Err(CallError::Interrupted(format!("the connection was cut: {e}"))),
                Ok(Some(Ok(bytes))) => self.buf.extend_from_slice(&bytes),
            }
        }
    }
}

fn is_local(url: &str) -> bool {
    let host = reqwest::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_lowercase)).unwrap_or_default();
    host == "localhost" || host == "::1" || host == "[::1]" || host == "0.0.0.0" || host.starts_with("127.")
}

/// Seconds from a Retry-After header: a number, or an HTTP date.
pub fn retry_after(headers: &HeaderMap) -> Option<f64> {
    let raw = headers.get(RETRY_AFTER)?.to_str().ok()?.trim().to_string();
    if let Ok(secs) = raw.parse::<f64>() {
        return secs.is_finite().then_some(secs.max(0.0));
    }
    let when = chrono::DateTime::parse_from_rfc2822(&raw).ok()?;
    let secs = (when.timestamp_millis() - chrono::Utc::now().timestamp_millis()) as f64 / 1000.0;
    Some(secs.max(0.0))
}

/// POST *body* as JSON. A stream comes back when the service sends one (or was asked for one and did not say JSON).
pub async fn post(
    client: &reqwest::Client,
    url: &str,
    headers: &[(String, String)],
    body: &Value,
    idle: Duration,
    cancel: &CancellationToken,
) -> Result<Body, CallError> {
    let mut map = HeaderMap::new();
    for (k, v) in headers {
        if let (Ok(name), Ok(value)) = (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(v)) {
            map.insert(name, value);
        }
    }
    let raw = serde_json::to_vec(body).map_err(|e| CallError::Interrupted(e.to_string()))?;
    let request = client.post(url).headers(map).header(CONTENT_TYPE, "application/json").body(raw).send();
    let resp = tokio::select! {
        _ = cancel.cancelled() => return Err(CallError::Cancelled),
        r = tokio::time::timeout(idle, request) => r,
    };
    let resp = match resp {
        Err(_) => {
            return Err(CallError::Network {
                message: "the service did not answer in time".into(),
                refused_local: false,
                connect: false,
            });
        }
        Ok(Err(e)) => {
            let refused = e.is_connect() && is_local(url);
            let message = if e.is_connect() {
                format!("could not connect to the service: {}", error_chain(&e))
            } else if e.is_timeout() {
                "the service did not answer in time".to_string()
            } else {
                format!("the request failed: {}", error_chain(&e))
            };
            return Err(CallError::Network { message, refused_local: refused, connect: e.is_connect() });
        }
        Ok(Ok(r)) => r,
    };
    let status = resp.status();
    if !status.is_success() {
        let after = retry_after(resp.headers());
        let text = tokio::select! {
            _ = cancel.cancelled() => return Err(CallError::Cancelled),
            t = tokio::time::timeout(idle, resp.text()) => t.ok().and_then(Result::ok).unwrap_or_default(),
        };
        return Err(CallError::Status { status: status.as_u16(), body: text, retry_after: after });
    }
    let ctype = resp.headers().get(CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_lowercase();
    let asked_stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    if ctype.contains("event-stream") || (asked_stream && !ctype.contains("json")) {
        return Ok(Body::Sse(SseReader::new(resp, idle)));
    }
    let text = tokio::select! {
        _ = cancel.cancelled() => return Err(CallError::Cancelled),
        t = tokio::time::timeout(idle, resp.text()) => match t {
            Err(_) => return Err(CallError::Interrupted("the reply did not finish in time".into())),
            Ok(Err(e)) => return Err(CallError::Interrupted(format!("the connection was cut: {e}"))),
            Ok(Ok(t)) => t,
        },
    };
    serde_json::from_str(&text)
        .map(Body::Json)
        .map_err(|e| CallError::Interrupted(format!("the API returned a reply that could not be parsed ({e})")))
}

fn error_chain(e: &dyn std::error::Error) -> String {
    let mut parts = vec![e.to_string()];
    let mut cur = e.source();
    while let Some(s) = cur {
        let text = s.to_string();
        if !parts.iter().any(|p| p.contains(&text)) {
            parts.push(text);
        }
        cur = s.source();
    }
    parts.join(": ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::stream;

    fn reader(chunks: Vec<&'static str>) -> SseReader {
        let s = stream::iter(chunks.into_iter().map(|c| Ok(c.as_bytes().to_vec())));
        SseReader::from_stream(Box::pin(s), Duration::from_secs(5))
    }

    #[tokio::test]
    async fn parses_events_split_across_chunks() {
        let mut r =
            reader(vec!["event: a\nda", "ta: {\"x\":1}\n\n: comment\n", "data: two\ndata: lines\n\ndata: tail"]);
        let cancel = CancellationToken::new();
        assert_eq!(r.next(&cancel).await.unwrap(), Some((Some("a".into()), "{\"x\":1}".into())));
        assert_eq!(r.next(&cancel).await.unwrap(), Some((None, "two\nlines".into())));
        assert_eq!(r.next(&cancel).await.unwrap(), Some((None, "tail".into())));
        assert_eq!(r.next(&cancel).await.unwrap(), None);
    }
}
