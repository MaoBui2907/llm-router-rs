//! A minimal SSE upstream over a real socket.
//!
//! `wiremock` answers with a single buffered body, which cannot show that the
//! router forwards *frames as they arrive* — a proxy that buffered the whole
//! stream would look identical. This helper speaks HTTP/1.1 on a real
//! `TcpListener`, writes each frame as its own chunked segment with a deliberate
//! delay between them, and can abort mid-stream or answer an error before the
//! first byte. That is what `docs/tasks.md §T5` AC-1/AC-2/AC-5/AC-6 need.

#![allow(dead_code)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// What the upstream should do for one request.
#[derive(Clone)]
pub struct SsePlan {
    /// Status line status.
    pub status: u16,
    pub content_type: String,
    /// Frames to send, in order. Each becomes one chunked segment.
    pub frames: Vec<Vec<u8>>,
    /// Pause before each frame, so arrival order and `ttft` are observable.
    pub delay: Duration,
    /// Drop the connection after this many frames (a mid-stream upstream fault).
    pub abort_after: Option<usize>,
}

impl SsePlan {
    /// A well-formed `text/event-stream` answer.
    pub fn sse(frames: Vec<Vec<u8>>) -> Self {
        Self {
            status: 200,
            content_type: "text/event-stream".to_string(),
            frames,
            delay: Duration::from_millis(0),
            abort_after: None,
        }
    }

    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    pub fn aborting_after(mut self, frames: usize) -> Self {
        self.abort_after = Some(frames);
        self
    }

    /// A plain JSON answer (no SSE) — e.g. an upstream error before any byte.
    pub fn json(status: u16, body: &str) -> Self {
        Self {
            status,
            content_type: "application/json".to_string(),
            frames: vec![body.as_bytes().to_vec()],
            delay: Duration::from_millis(0),
            abort_after: None,
        }
    }

    /// The exact bytes the client is entitled to see, in order.
    pub fn wire_body(&self) -> Vec<u8> {
        let mut body = Vec::new();
        for frame in &self.frames {
            body.extend_from_slice(frame);
        }
        body
    }
}

/// One request the upstream received, captured before answering.
#[derive(Clone, Debug)]
pub struct Captured {
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Captured {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// A running SSE upstream bound to an ephemeral port.
pub struct SseUpstream {
    /// `base_url` for the provider row (ends in `/v1`).
    pub base_url: String,
    requests: Arc<Mutex<Vec<Captured>>>,
}

impl SseUpstream {
    pub async fn start(plan: SsePlan) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("binds an ephemeral port");
        let addr = listener.local_addr().expect("local addr");
        let requests: Arc<Mutex<Vec<Captured>>> = Arc::new(Mutex::new(Vec::new()));
        let captured = requests.clone();

        tokio::spawn(async move {
            loop {
                let Ok((socket, _)) = listener.accept().await else {
                    return;
                };
                let plan = plan.clone();
                let captured = captured.clone();
                tokio::spawn(async move {
                    serve(socket, plan, captured).await;
                });
            }
        });

        Self {
            base_url: format!("http://{addr}/v1"),
            requests,
        }
    }

    /// Every request the upstream has answered so far.
    pub fn requests(&self) -> Vec<Captured> {
        self.requests.lock().expect("not poisoned").clone()
    }

    pub fn request_count(&self) -> usize {
        self.requests.lock().expect("not poisoned").len()
    }
}

async fn serve(mut socket: TcpStream, plan: SsePlan, captured: Arc<Mutex<Vec<Captured>>>) {
    let Some(request) = read_request(&mut socket).await else {
        return;
    };
    captured.lock().expect("not poisoned").push(request);

    let mut head = format!(
        "HTTP/1.1 {} OK\r\ncontent-type: {}\r\n",
        plan.status, plan.content_type
    );
    if plan.content_type.starts_with("text/event-stream") {
        head.push_str("transfer-encoding: chunked\r\n");
    } else {
        head.push_str(&format!("content-length: {}\r\n", plan.wire_body().len()));
    }
    head.push_str("\r\n");
    if socket.write_all(head.as_bytes()).await.is_err() {
        return;
    }

    for (index, frame) in plan.frames.iter().enumerate() {
        if let Some(limit) = plan.abort_after {
            if index >= limit {
                // Close without the terminating chunk: a transport fault in the
                // middle of the stream.
                let _ = socket.shutdown().await;
                return;
            }
        }
        if !plan.delay.is_zero() {
            tokio::time::sleep(plan.delay).await;
        }
        let write = if plan.content_type.starts_with("text/event-stream") {
            let frame = format!(
                "{:x}\r\n{}\r\n",
                frame.len(),
                String::from_utf8_lossy(frame)
            );
            socket.write_all(frame.as_bytes()).await
        } else {
            socket.write_all(frame).await
        };
        if write.is_err() {
            return;
        }
        if socket.flush().await.is_err() {
            return;
        }
    }

    if plan.content_type.starts_with("text/event-stream") {
        let _ = socket.write_all(b"0\r\n\r\n").await;
        let _ = socket.flush().await;
    }
    let _ = socket.shutdown().await;
}

/// Read one request off the socket: headers, then exactly `content-length` bytes.
async fn read_request(socket: &mut TcpStream) -> Option<Captured> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = find(&buffer, b"\r\n\r\n") {
            break position;
        }
        if buffer.len() > 1024 * 1024 {
            return None;
        }
    };

    let head = String::from_utf8_lossy(&buffer[..head_end]).to_string();
    let mut headers = Vec::new();
    for line in head.lines().skip(1) {
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_string(), value.trim().to_string()));
        }
    }
    let content_length = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);

    let mut body = buffer[(head_end + 4).min(buffer.len())..].to_vec();
    while body.len() < content_length {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }

    Some(Captured { headers, body })
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}
