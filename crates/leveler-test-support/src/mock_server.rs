//! A minimal scriptable HTTP/1.1 server that mimics an OpenAI-compatible
//! provider. It serves one queued [`MockResponse`] per incoming connection.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;

/// A scripted response for one connection.
#[derive(Debug, Clone)]
pub enum MockResponse {
    /// 200 `text/event-stream` written as one body, then a clean close.
    Sse { body: String },
    /// Stream the opening frame, then wait for the test to release the tail.
    GatedSse {
        first: String,
        tail: String,
        release: Arc<tokio::sync::Notify>,
    },
    /// 200 stream written as separate raw byte chunks (to force fragmentation),
    /// each flushed with a small delay, then a clean close.
    RawChunks { chunks: Vec<Vec<u8>> },
    /// 200 with a body shorter than its declared Content-Length, then close.
    /// Unlike a clean SSE EOF, this produces an actual HTTP body read error.
    TruncatedBody { body: String, content_type: String },
    /// A 200 that sends a response head and the first bytes of a body, then goes
    /// silent without closing or terminating the message.
    ///
    /// This is what a stalled gateway looks like from the client: the read-idle
    /// timeout is the only thing that ends it, and reqwest reports that as
    /// "error decoding response body". It is the shape the transport observation
    /// exists for.
    StallAfterPartialBody { chunk: String, content_type: String },
    /// A 200 JSON body preceded by `silent_ms` of complete silence — no
    /// headers, no bytes — the shape of a non-streaming provider whose model
    /// is still thinking.
    SilentThenJson { silent_ms: u64, body: String },
    /// Accept the connection, read the whole request, and then answer nothing
    /// at all — no status line, no headers, no bytes, and no close. This is the
    /// shape of an upstream that received the request and never responded, which
    /// the client can only classify from its own read-idle timeout.
    NeverResponds,
    /// A non-2xx status with a JSON body.
    Status { code: u16, body: String },
    /// A non-2xx status with a JSON body and extra response headers.
    StatusWithHeaders {
        code: u16,
        body: String,
        headers: Vec<(String, String)>,
    },
}

impl MockResponse {
    /// A clean SSE stream: each frame becomes a `data: <frame>` event, followed
    /// by a terminal `[DONE]` sentinel.
    pub fn sse(frames: &[&str]) -> Self {
        let mut body = String::new();
        for f in frames {
            body.push_str("data: ");
            body.push_str(f);
            body.push_str("\n\n");
        }
        body.push_str("data: [DONE]\n\n");
        MockResponse::Sse { body }
    }

    /// An SSE stream that ends abruptly with no `[DONE]` and no finish event,
    /// simulating a mid-stream interruption.
    pub fn sse_interrupted(frames: &[&str]) -> Self {
        let mut body = String::new();
        for f in frames {
            body.push_str("data: ");
            body.push_str(f);
            body.push_str("\n\n");
        }
        MockResponse::Sse { body }
    }

    /// A raw byte stream split at arbitrary boundaries.
    pub fn fragmented(full_body: &str, chunk_size: usize) -> Self {
        let bytes = full_body.as_bytes();
        let chunks = bytes
            .chunks(chunk_size.max(1))
            .map(|c| c.to_vec())
            .collect();
        MockResponse::RawChunks { chunks }
    }

    /// A 200 response with a plain JSON body (for non-streaming `generate`).
    pub fn json_ok(body: &str) -> Self {
        MockResponse::Status {
            code: 200,
            body: body.to_string(),
        }
    }

    /// HTTP 429.
    pub fn too_many_requests() -> Self {
        MockResponse::Status {
            code: 429,
            body: r#"{"error":{"message":"rate limited"}}"#.to_string(),
        }
    }

    /// HTTP 429 with a `Retry-After: <secs>` header.
    pub fn too_many_requests_retry_after(secs: u64) -> Self {
        MockResponse::StatusWithHeaders {
            code: 429,
            body: r#"{"error":{"message":"rate limited"}}"#.to_string(),
            headers: vec![("Retry-After".to_string(), secs.to_string())],
        }
    }

    /// HTTP 500.
    pub fn server_error() -> Self {
        MockResponse::Status {
            code: 500,
            body: r#"{"error":{"message":"boom"}}"#.to_string(),
        }
    }
}

/// A running mock provider. Drop to stop it (the accept task is aborted).
pub struct MockServer {
    addr: SocketAddr,
    request_count: Arc<AtomicUsize>,
    request_bodies: Arc<Mutex<Vec<String>>>,
    request_heads: Arc<Mutex<Vec<String>>>,
    queue: Arc<Mutex<VecDeque<MockResponse>>>,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

impl MockServer {
    /// Start a server that serves `responses` in order (repeating the last once
    /// exhausted) on `127.0.0.1` with an OS-assigned port.
    pub async fn start(responses: Vec<MockResponse>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        let queue = Arc::new(Mutex::new(VecDeque::from(responses)));
        let request_count = Arc::new(AtomicUsize::new(0));
        let request_bodies = Arc::new(Mutex::new(Vec::new()));
        let request_heads = Arc::new(Mutex::new(Vec::new()));

        let count = request_count.clone();
        let bodies = request_bodies.clone();
        let heads = request_heads.clone();
        let accept_queue = queue.clone();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let queue = accept_queue.clone();
                let count = count.clone();
                let bodies = bodies.clone();
                let heads = heads.clone();
                tokio::spawn(async move {
                    let mut stream = stream;
                    let parsed = drain_request(&mut stream).await;
                    // A host network proxy probes random loopback ports with
                    // `CONNECT`. That connection is not a provider request:
                    // dropping it without counting or taking a scripted
                    // response keeps the mock's queue the test's own.
                    if parsed
                        .as_ref()
                        .is_some_and(|(head, _)| head.starts_with("CONNECT "))
                    {
                        return;
                    }
                    if let Some((head, body)) = parsed {
                        heads.lock().await.push(head);
                        bodies.lock().await.push(body);
                    }
                    let response = {
                        let mut q = queue.lock().await;
                        if q.len() > 1 {
                            q.pop_front()
                        } else {
                            q.front().cloned()
                        }
                    };
                    count.fetch_add(1, Ordering::SeqCst);
                    if let Some(resp) = response {
                        let _ = serve(stream, resp).await;
                    }
                });
            }
        });

        Self {
            addr,
            request_count,
            request_bodies,
            request_heads,
            queue,
            handle,
        }
    }

    /// Convenience: start with a single response repeated for all connections.
    pub async fn start_one(response: MockResponse) -> Self {
        Self::start(vec![response]).await
    }

    /// Append a response for a later connection.
    ///
    /// A test whose reply depends on a fact only the running runtime produces
    /// (the id of the background task it just started) pushes the script after
    /// that fact exists instead of predicting it.
    pub async fn push(&self, response: MockResponse) {
        self.queue.lock().await.push_back(response);
    }

    /// Drop every response still queued. A test with two sessions shares one
    /// mock script; the first session's held-last response would otherwise be
    /// inherited by the second session's first request.
    pub async fn clear(&self) {
        self.queue.lock().await.clear();
    }

    /// The base URL to point a provider at, e.g. `http://127.0.0.1:54321`.
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// How many requests have been received so far.
    /// Raw request bodies received so far, in arrival order. Lets a test
    /// assert what the "model" was actually sent (e.g. context-isolation
    /// hard gates).
    pub async fn request_bodies(&self) -> Vec<String> {
        self.request_bodies.lock().await.clone()
    }

    /// Raw request heads (request line + headers) received so far, in arrival
    /// order. Lets a test assert the path, method and authorization header a
    /// client actually sent; the head never includes a body.
    pub async fn request_heads(&self) -> Vec<String> {
        self.request_heads.lock().await.clone()
    }

    pub fn request_count(&self) -> usize {
        self.request_count.load(Ordering::SeqCst)
    }
}

/// Write the scripted response (the request was already drained/recorded).
async fn serve(mut stream: TcpStream, response: MockResponse) -> std::io::Result<()> {
    match response {
        MockResponse::TruncatedBody { body, content_type } => {
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len() + 1
            );
            stream.write_all(header.as_bytes()).await?;
            stream.write_all(body.as_bytes()).await?;
            stream.flush().await?;
        }
        MockResponse::StallAfterPartialBody {
            chunk,
            content_type,
        } => {
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\n\
                 Transfer-Encoding: chunked\r\nConnection: keep-alive\r\n\r\n"
            );
            stream.write_all(header.as_bytes()).await?;
            let framed = format!("{:x}\r\n{chunk}\r\n", chunk.len());
            stream.write_all(framed.as_bytes()).await?;
            stream.flush().await?;
            // Hold the connection open exactly like a gateway that stopped
            // forwarding: no terminator, no close, no further bytes. The client's
            // own read-idle budget is what ends the request.
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        }
        MockResponse::Sse { body } => {
            let header = "HTTP/1.1 200 OK\r\n\
                 Content-Type: text/event-stream\r\n\
                 Cache-Control: no-cache\r\n\
                 Connection: close\r\n\r\n";
            stream.write_all(header.as_bytes()).await?;
            stream.write_all(body.as_bytes()).await?;
            stream.flush().await?;
        }
        MockResponse::RawChunks { chunks } => {
            let header = "HTTP/1.1 200 OK\r\n\
                 Content-Type: text/event-stream\r\n\
                 Cache-Control: no-cache\r\n\
                 Connection: close\r\n\r\n";
            stream.write_all(header.as_bytes()).await?;
            stream.flush().await?;
            for chunk in chunks {
                stream.write_all(&chunk).await?;
                stream.flush().await?;
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        MockResponse::GatedSse {
            first,
            tail,
            release,
        } => {
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n")
                .await?;
            stream.write_all(first.as_bytes()).await?;
            stream.flush().await?;
            release.notified().await;
            stream.write_all(tail.as_bytes()).await?;
            stream.flush().await?;
        }
        MockResponse::SilentThenJson { silent_ms, body } => {
            tokio::time::sleep(Duration::from_millis(silent_ms)).await;
            let header = format!(
                "HTTP/1.1 200 OK\r\n\
                 Content-Type: application/json\r\n\
                 Content-Length: {}\r\n\
                 Connection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(header.as_bytes()).await?;
            stream.write_all(body.as_bytes()).await?;
            stream.flush().await?;
        }
        MockResponse::NeverResponds => {
            // Hold the connection open and never write: only the client's own
            // read-idle timeout can end this. Returning here would close the
            // socket and surface as a truncated response instead of a timeout.
            std::future::pending::<()>().await
        }
        MockResponse::Status { code, body } => {
            let reason = reason_phrase(code);
            let header = format!(
                "HTTP/1.1 {code} {reason}\r\n\
                 Content-Type: application/json\r\n\
                 Content-Length: {}\r\n\
                 Connection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(header.as_bytes()).await?;
            stream.write_all(body.as_bytes()).await?;
            stream.flush().await?;
        }
        MockResponse::StatusWithHeaders {
            code,
            body,
            headers,
        } => {
            let reason = reason_phrase(code);
            let mut header = format!(
                "HTTP/1.1 {code} {reason}\r\n\
                 Content-Type: application/json\r\n\
                 Content-Length: {}\r\n",
                body.len()
            );
            for (name, value) in headers {
                header.push_str(&format!("{name}: {value}\r\n"));
            }
            header.push_str("Connection: close\r\n\r\n");
            stream.write_all(header.as_bytes()).await?;
            stream.write_all(body.as_bytes()).await?;
            stream.flush().await?;
        }
    }
    stream.shutdown().await.ok();
    Ok(())
}

/// Read and discard the whole request — headers *and* the body indicated by
/// `Content-Length`. Draining only the headers (as an earlier version did) let
/// the server respond and close the socket while the client was still writing a
/// large body; the resulting RST surfaced in reqwest as "error decoding response
/// body". Small requests fit in the first TCP segments and happened to pass,
/// making the bug size-dependent and flaky. Reading the declared body length
/// first lets the client finish writing before we close.
async fn drain_request(stream: &mut TcpStream) -> Option<(String, String)> {
    let mut buf = [0u8; 4096];
    let mut seen = Vec::new();
    let mut header_end = None;
    // 1. Read until the header terminator.
    while header_end.is_none() {
        let read = tokio::time::timeout(Duration::from_millis(500), stream.read(&mut buf)).await;
        match read {
            Ok(Ok(0)) => return None,
            Ok(Ok(n)) => {
                seen.extend_from_slice(&buf[..n]);
                header_end = seen
                    .windows(4)
                    .position(|w| w == b"\r\n\r\n")
                    .map(|p| p + 4);
            }
            _ => return None,
        }
    }
    // 2. Read the rest of the body declared by Content-Length, if any.
    let header_end = header_end.unwrap();
    let content_length = parse_content_length(&seen[..header_end]);
    let mut body_read = seen.len() - header_end;
    while body_read < content_length {
        let read = tokio::time::timeout(Duration::from_millis(500), stream.read(&mut buf)).await;
        match read {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => {
                seen.extend_from_slice(&buf[..n]);
                body_read += n;
            }
            _ => break,
        }
    }
    Some((
        String::from_utf8_lossy(&seen[..header_end]).into_owned(),
        String::from_utf8_lossy(&seen[header_end..]).into_owned(),
    ))
}

/// Parse a `Content-Length` header value (case-insensitive) from raw header
/// bytes; returns 0 when absent or unparsable.
fn parse_content_length(headers: &[u8]) -> usize {
    let text = String::from_utf8_lossy(headers);
    for line in text.split("\r\n") {
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            return value.trim().parse().unwrap_or(0);
        }
    }
    0
}

fn reason_phrase(code: u16) -> &'static str {
    match code {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    /// A host network proxy probes random loopback ports with `CONNECT`.
    /// That is not a request to the scripted provider: it must not be counted,
    /// recorded, or allowed to consume a queued response.
    #[tokio::test]
    async fn a_proxy_connect_probe_is_not_a_provider_request() {
        let server = MockServer::start(vec![
            MockResponse::Status {
                code: 200,
                body: "first".to_string(),
            },
            MockResponse::Status {
                code: 200,
                body: "second".to_string(),
            },
        ])
        .await;
        let mut probe = TcpStream::connect(server.addr).await.unwrap();
        probe
            .write_all(
                b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\
                  Proxy-Connection: keep-alive\r\n\r\n",
            )
            .await
            .unwrap();
        let mut byte = [0u8; 1];
        let _ = tokio::time::timeout(Duration::from_secs(2), probe.read(&mut byte)).await;
        assert_eq!(
            server.request_count(),
            0,
            "a CONNECT probe is not a provider request"
        );
        assert!(server.request_heads().await.is_empty());
        assert!(server.request_bodies().await.is_empty());

        let mut real = TcpStream::connect(server.addr).await.unwrap();
        real.write_all(
            b"POST /chat/completions HTTP/1.1\r\nHost: localhost\r\n\
              Content-Length: 2\r\n\r\n{}",
        )
        .await
        .unwrap();
        let mut response = Vec::new();
        real.read_to_end(&mut response).await.unwrap();
        let text = String::from_utf8_lossy(&response);
        assert!(
            text.contains("first"),
            "the probe must not consume the next scripted response: {text}"
        );
        assert_eq!(server.request_count(), 1);
    }
}
