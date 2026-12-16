//! T5 / HYP-309 — SSE pass-through, `ttft`, and the usage row of a stream
//! (`docs/tasks.md §T5` AC-1…AC-6).
//!
//! Two kinds of upstream are used on purpose:
//!
//! * `wiremock` for the byte-identity fixture (AC-1) — the classic shape,
//!   comparable to a recorded provider response;
//! * [`sse_upstream`] for everything that has to be observable *while* the stream
//!   is open (AC-2 `ttft`, AC-5 client disconnect, AC-6 upstream fault) — it
//!   writes each event as its own chunked segment with a real delay, so a router
//!   that buffered the whole response would fail these tests.
//!
//! The client reads with `reqwest::Response::chunk()`, which yields body frames
//! as they arrive, and records the arrival time of each one.

mod common;
mod sse_upstream;

use std::time::{Duration, Instant};

use common::*;
use sse_upstream::{SsePlan, SseUpstream};
use wiremock::matchers::{header_exists, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const PRICE_IN: i64 = 200_000; // 0.2 USD / 1M uncached input tokens
const PRICE_CACHED: i64 = 50_000; // 0.05 USD / 1M cached input tokens
const PRICE_OUT: i64 = 800_000; // 0.8 USD / 1M completion tokens

fn alias_body(alias: &str) -> String {
    format!(
        r#"{{"model":"{alias}","stream":true,"stream_options":{{"include_usage":true}},"messages":[{{"role":"user","content":"ping"}}]}}"#
    )
}

/// The events of a streamed answer. The payloads are deliberately awkward: a
/// Vietnamese + emoji payload, an `event:`/`id:` pair, a comment line, CRLF and
/// LF mixed, a `data:` line that is not JSON and a trailing `[DONE]`.
fn fixture_events() -> Vec<Vec<u8>> {
    vec![
        b"data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Xin ch\xc3\xa0o \xf0\x9f\x91\x8b\"}}]}\n\n".to_vec(),
        b"event: ping\nid: 7\ndata: {\"note\":\"kh\xe1\xbb\x8fng c\xc3\xb3 event\"}\n\n".to_vec(),
        b": keep-alive comment\n\n".to_vec(),
        b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\" d\xe1\xba\xa5u ti\xe1\xba\xbfng Vi\xe1\xbb\x87t: \xe1\xba\xb7 \xe1\xbb\x87 \xe1\xbb\xa1\"}}]}\r\n\r\n".to_vec(),
        b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":10,\"total_tokens\":20,\"prompt_tokens_details\":{\"cached_tokens\":0}}}\n\n".to_vec(),
        b"data: [DONE]\n\n".to_vec(),
    ]
}

async fn seed(harness: &Harness, base_url: &str, alias: &str) -> (String, i64, i64) {
    let mut browser = harness.admin().await;
    let provider_id = harness
        .create_provider(&mut browser, "sse", base_url, UPSTREAM_KEY)
        .await;
    let reply = harness
        .create_alias(
            &mut browser,
            alias,
            provider_id,
            "mock-model",
            PRICE_IN,
            Some(PRICE_CACHED),
            PRICE_OUT,
        )
        .await;
    assert_eq!(reply.status, 303, "alias create: {}", reply.body);
    let alias_id =
        sqlx::query_scalar("SELECT id FROM model_alias WHERE alias = ?1 ORDER BY id DESC LIMIT 1")
            .bind(alias)
            .fetch_one(&harness.state.pool)
            .await
            .expect("alias row");
    let (key, key_id) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;
    (key, key_id, alias_id)
}

/// One streamed response: every body frame with the moment it arrived.
struct Streamed {
    status: u16,
    headers: Vec<(String, String)>,
    frames: Vec<(Duration, Vec<u8>)>,
    total: Duration,
}

impl Streamed {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn body(&self) -> Vec<u8> {
        self.frames
            .iter()
            .flat_map(|(_, bytes)| bytes.clone())
            .collect()
    }
}

async fn stream(harness: &Harness, key: &str, alias: &str) -> Streamed {
    stream_with(harness, key, alias, false).await
}

/// [`stream`] that tolerates the connection breaking after the headers — what a
/// real SSE client sees when the upstream dies mid-stream.
async fn stream_interrupted(harness: &Harness, key: &str, alias: &str) -> Streamed {
    stream_with(harness, key, alias, true).await
}

async fn stream_with(harness: &Harness, key: &str, alias: &str, tolerate_fault: bool) -> Streamed {
    // A fresh client: no connection reuse, so the head-of-line state is clean.
    let http = reqwest::Client::builder().build().expect("client builds");
    let started = Instant::now();
    let response = http
        .post(format!("{}/v1/chat/completions", harness.base))
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {key}"))
        .body(alias_body(alias))
        .send()
        .await
        .expect("stream request starts");
    let status = response.status().as_u16();
    let headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_ascii_lowercase(),
                value.to_str().unwrap_or_default().to_string(),
            )
        })
        .collect();

    let mut response = response;
    let mut frames = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => frames.push((started.elapsed(), chunk.to_vec())),
            Ok(None) => break,
            Err(error) if tolerate_fault => {
                // The fault the router injected (it cuts the body instead of
                // pretending the answer is complete).
                assert!(
                    !frames.is_empty(),
                    "the frames sent before the fault must arrive: {error}"
                );
                break;
            }
            Err(error) => panic!("a frame arrives: {error}"),
        }
    }
    Streamed {
        status,
        headers,
        frames,
        total: started.elapsed(),
    }
}

/// Wait for the detached stream finaliser to commit its row, then return the
/// `usage_log` rows. The finaliser runs after the response, so a first immediate
/// flush can legitimately see nothing (`proxy/stream.rs`).
async fn usage_rows_when(harness: &Harness, at_least: usize) -> Vec<UsageSnapshot> {
    for _ in 0..400 {
        let rows = harness.usage_rows().await;
        if rows.len() >= at_least {
            return rows;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("expected at least {at_least} usage_log rows, got a timeout");
}

// ---------------------------------------------------------------------------
// AC-1 — the client receives exactly the upstream bytes
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_streamed_body_is_forwarded_byte_for_byte() {
    let plan = SsePlan::sse(fixture_events());
    let upstream = SseUpstream::start(plan.clone()).await;
    let harness = Harness::start().await;
    let (key, _, _) = seed(&harness, &upstream.base_url, "ds-flash").await;

    let reply = stream(&harness, &key, "ds-flash").await;
    assert_eq!(
        reply.status,
        200,
        "body: {:?}",
        String::from_utf8_lossy(&reply.body())
    );
    assert_eq!(
        reply.body(),
        plan.wire_body(),
        "AC-1: the client body must equal the upstream body byte for byte"
    );
    assert!(
        reply.frames.len() > 1,
        "AC-1: frames must be forwarded as they arrive, got {}",
        reply.frames.len()
    );
}

#[tokio::test]
async fn a_wiremock_sse_fixture_also_comes_back_unchanged() {
    // The same guarantee against a buffered mock: one response body, compared as
    // whole bytes (the shape `docs/tasks.md §T5` AC-1 asks for).
    let body: Vec<u8> = fixture_events().concat();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(body.clone(), "text/event-stream"))
        .mount(&server)
        .await;

    let harness = Harness::start().await;
    let (key, _, _) = seed(&harness, &format!("{}/v1", server.uri()), "ds-flash").await;

    let reply = stream(&harness, &key, "ds-flash").await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body(), body, "AC-1: byte-identical against wiremock");
    assert_eq!(
        reply.header("cache-control"),
        Some("no-cache"),
        "docs/spec.md §4.2 requires cache-control: no-cache"
    );
    assert_eq!(reply.header("x-accel-buffering"), Some("no"));
}

// ---------------------------------------------------------------------------
// AC-2 — ttft: the first frame reaches the client before the upstream is done
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_first_frame_arrives_before_the_upstream_finishes_and_ttft_is_smaller() {
    let plan = SsePlan::sse(fixture_events()).with_delay(Duration::from_millis(200));
    let upstream = SseUpstream::start(plan).await;
    let harness = Harness::start().await;
    let (key, _, _) = seed(&harness, &upstream.base_url, "ds-flash").await;

    let reply = stream(&harness, &key, "ds-flash").await;
    assert_eq!(reply.status, 200);

    let (first_at, _) = reply.frames.first().expect("at least one frame");
    assert!(
        *first_at < reply.total - Duration::from_millis(100),
        "AC-2: the first frame ({first_at:?}) must reach the client well before the \
         stream ends ({:?}) — a buffered proxy would deliver both together",
        reply.total
    );

    let rows = usage_rows_when(&harness, 1).await;
    let row = &rows[0];
    let ttft = row.ttft_ms.expect("a stream records ttft");
    let latency = row.latency_ms;
    assert!(ttft > 0, "AC-2: ttft_ms must be positive, got {ttft}");
    assert!(
        ttft < latency,
        "AC-2: ttft ({ttft}) must be smaller than latency ({latency})"
    );
    assert_eq!(row.stream, 1, "the row must be flagged as a stream");
    assert_eq!(row.outcome, "ok");
}

// ---------------------------------------------------------------------------
// AC-3 — usage from the final event is charged
// ---------------------------------------------------------------------------

#[tokio::test]
async fn usage_from_the_last_event_is_recorded_and_charged() {
    let plan = SsePlan::sse(fixture_events()).with_delay(Duration::from_millis(10));
    let upstream = SseUpstream::start(plan).await;
    let harness = Harness::start().await;
    let (key, key_id, alias_id) = seed(&harness, &upstream.base_url, "ds-flash").await;

    let reply = stream(&harness, &key, "ds-flash").await;
    assert_eq!(reply.status, 200);

    let rows = usage_rows_when(&harness, 1).await;
    let row = &rows[0];
    assert_eq!(row.usage_source, "upstream", "AC-3");
    assert_eq!(row.prompt_tokens, Some(10));
    assert_eq!(row.completion_tokens, Some(10));
    assert_eq!(row.cached_tokens, Some(0));
    // §7.1: ceil(10*200_000/1e6)=2 + ceil(10*800_000/1e6)=8 = 10 micro-USD.
    assert_eq!(row.cost_micro_usd, 10, "AC-3: cost per docs/schema.md §7.1");
    assert_eq!(row.model_alias_id, Some(alias_id));
    assert_eq!(row.client_key_id, Some(key_id));

    // The price snapshot is taken from the alias at request time.
    assert_eq!(row.price_in_snapshot, Some(PRICE_IN));
    assert_eq!(row.price_out_snapshot, Some(PRICE_OUT));

    // The quota window was settled by the same finaliser.
    let window = harness
        .window(key_id, "month")
        .await
        .expect("the month window exists");
    assert_eq!(window.used_micro_usd, 10, "AC-3: the stream is charged");
    assert_eq!(window.pending_micro_usd, 0, "the reservation is released");
}

// ---------------------------------------------------------------------------
// AC-4 — no usage → NULL tokens, cost 0, counted as missing
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_stream_without_usage_is_missing_never_guessed() {
    let plan = SsePlan::sse(vec![
        b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n".to_vec(),
        b"data: [DONE]\n\n".to_vec(),
    ]);
    let upstream = SseUpstream::start(plan).await;
    let harness = Harness::start().await;
    let (key, key_id, _) = seed(&harness, &upstream.base_url, "ds-flash").await;

    let reply = stream(&harness, &key, "ds-flash").await;
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body())
    );

    let rows = usage_rows_when(&harness, 1).await;
    let row = &rows[0];
    assert_eq!(row.usage_source, "missing", "AC-4");
    assert_eq!(row.prompt_tokens, None);
    assert_eq!(row.completion_tokens, None);
    assert_eq!(row.cached_tokens, None);
    assert_eq!(row.cost_micro_usd, 0, "AC-4: no usage is never an estimate");
    assert_eq!(row.outcome, "ok");

    // The dashboard counter the operator watches is the view's
    // `requests_missing_usage` (`docs/schema.md §7`).
    let missing: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(requests_missing_usage), 0) FROM v_usage_daily WHERE client_key_id = ?1",
    )
    .bind(key_id)
    .fetch_one(&harness.state.pool)
    .await
    .expect("the view aggregates");
    assert_eq!(missing, 1, "AC-4: requests_missing_usage must increase");
}

// ---------------------------------------------------------------------------
// AC-5 — the client hangs up mid-stream and the row still exists
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_client_that_disconnects_mid_stream_still_gets_a_row() {
    // Six frames, 150 ms apart: long enough that the client can leave in the
    // middle and the proxy is provably still writing.
    let mut frames: Vec<Vec<u8>> = vec![
        // HYP-466 M2: the billing block arrives on the first event, before the
        // client hangs up, so the disconnect must not lose it.
        b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":10,\"total_tokens\":20,\"cost\":0,\"opencode\":{\"list_cost\":0.000123,\"allowance\":0.0000456,\"billing_source\":\"go\"}}}\n\n".to_vec(),
    ];
    frames.extend((0..6).map(|index| {
        format!(
            "data: {{\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"frame-{index}\"}}}}]}}\n\n"
        )
        .into_bytes()
    }));
    let plan = SsePlan::sse(frames).with_delay(Duration::from_millis(150));
    let upstream = SseUpstream::start(plan).await;
    // HYP-492: with a 60 s flush timer, a finaliser that waited for the timer
    // (or left settle outside the writer) would fail the 4 s row wait below.
    let harness = Harness::start_env(&[("ROUTER_USAGE_FLUSH_MS", "60000")]).await;
    let (key, key_id, _) = seed(&harness, &upstream.base_url, "ds-flash").await;

    let http = reqwest::Client::builder().build().expect("client builds");
    let mut response = http
        .post(format!("{}/v1/chat/completions", harness.base))
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {key}"))
        .body(alias_body("ds-flash"))
        .send()
        .await
        .expect("stream request starts");
    assert_eq!(response.status().as_u16(), 200);
    let first = response
        .chunk()
        .await
        .expect("the first frame arrives")
        .expect("a frame");
    assert!(!first.is_empty());
    // Hang up while the upstream still has five frames to send.
    drop(response);

    let rows = usage_rows_when(&harness, 1).await;
    assert_eq!(rows.len(), 1, "AC-5: exactly one row for one request");
    let row = &rows[0];
    assert_eq!(
        row.outcome, "client_closed",
        "AC-5: a disconnect *before* the final frame must still be recorded, got {}",
        row.outcome
    );
    assert_eq!(row.stream, 1);
    assert_eq!(row.client_key_id, Some(key_id));
    // HYP-466 M2: all four billing columns survive a mid-stream disconnect.
    assert_eq!(row.upstream_cost_micro_usd, Some(0));
    assert_eq!(row.upstream_list_cost_micro_usd, Some(123));
    assert_eq!(row.upstream_allowance_micro_usd, Some(46));
    assert_eq!(row.upstream_billing_source.as_deref(), Some("go"));

    // The reservation must not leak: the finaliser settles it (`docs/spec.md §7.4`).
    // HYP-492: the settle travels through the usage writer and charges the usage
    // block that arrived before the client left (10 prompt + 10 completion = 10 µ$).
    let window = harness.window(key_id, "month").await.expect("window");
    assert_eq!(
        window.pending_micro_usd, 0,
        "AC-5: the held reservation is released when the client leaves"
    );
    assert_eq!(
        window.used_micro_usd, 10,
        "AC-5: the finaliser settles the stream cost through the writer"
    );
    assert_eq!(window.used_requests, 1);
    assert_eq!(window.used_tokens, 20);
}

// ---------------------------------------------------------------------------
// HYP-469 — a client that hangs up *after* the final frame finished normally
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_client_that_closes_after_the_final_frame_is_recorded_as_ok() {
    // The answer ends with `data: [DONE]`, but the upstream keeps its socket open a
    // while longer (keep-alive padding), which is exactly when a client that stops
    // reading at the sentinel makes the router see a dropped body (HYP-469).
    let plan = SsePlan::sse(vec![
        b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n".to_vec(),
        b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":10,\"total_tokens\":20,\"prompt_tokens_details\":{\"cached_tokens\":0}}}\n\n".to_vec(),
        b"data: [DONE]\n\n".to_vec(),
        b": keep-alive after the answer\n\n".to_vec(),
        b": keep-alive after the answer\n\n".to_vec(),
        b": keep-alive after the answer\n\n".to_vec(),
    ])
    .with_delay(Duration::from_millis(150));
    let upstream = SseUpstream::start(plan).await;
    let harness = Harness::start().await;
    let (key, key_id, _) = seed(&harness, &upstream.base_url, "ds-flash").await;

    let http = reqwest::Client::builder().build().expect("client builds");
    let mut response = http
        .post(format!("{}/v1/chat/completions", harness.base))
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {key}"))
        .body(alias_body("ds-flash"))
        .send()
        .await
        .expect("stream request starts");
    assert_eq!(response.status().as_u16(), 200);

    // Read exactly until the sentinel, then hang up while the upstream still has
    // frames to send.
    let sentinel = b"[DONE]";
    let mut body = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !body
            .windows(sentinel.len())
            .any(|window| window == sentinel)
        {
            let chunk = response
                .chunk()
                .await
                .expect("a frame arrives")
                .expect("the stream is not over yet");
            body.extend_from_slice(&chunk);
        }
    })
    .await
    .expect("the sentinel frame must arrive before the padding does");
    drop(response);

    let rows = usage_rows_when(&harness, 1).await;
    assert_eq!(rows.len(), 1, "one request, one row");
    let row = &rows[0];
    assert_eq!(
        row.outcome, "ok",
        "HYP-469: hanging up after the final frame is not an interrupted stream"
    );
    assert_eq!(row.usage_source, "upstream", "the parsed usage is kept");
    assert_eq!(row.prompt_tokens, Some(10));
    assert_eq!(row.completion_tokens, Some(10));
    // §7.1: ceil(10*200_000/1e6)=2 + ceil(10*800_000/1e6)=8 = 10 micro-USD.
    assert_eq!(row.cost_micro_usd, 10, "the answer is charged in full");
    assert_eq!(row.error_code, None, "a completed stream has no error code");
    assert_eq!(row.client_key_id, Some(key_id));

    let window = harness.window(key_id, "month").await.expect("window");
    assert_eq!(window.used_micro_usd, 10, "the quota is settled");
    assert_eq!(window.pending_micro_usd, 0, "nothing stays reserved");
}

// ---------------------------------------------------------------------------
// AC-6 — upstream fails before the first byte: error status, no retry
// ---------------------------------------------------------------------------

#[tokio::test]
async fn an_upstream_error_before_the_first_byte_is_not_retried() {
    let plan = SsePlan::json(
        500,
        r#"{"error":{"message":"upstream exploded","type":"server_error","code":"boom"}}"#,
    );
    let upstream = SseUpstream::start(plan).await;
    let harness = Harness::start().await;
    let (key, _, _) = seed(&harness, &upstream.base_url, "ds-flash").await;

    let reply = stream(&harness, &key, "ds-flash").await;
    assert_eq!(
        reply.status,
        500,
        "AC-6: the upstream error status is forwarded verbatim, body {:?}",
        String::from_utf8_lossy(&reply.body())
    );
    assert!(
        String::from_utf8_lossy(&reply.body()).contains("upstream exploded"),
        "the upstream error body is forwarded verbatim"
    );

    let rows = usage_rows_when(&harness, 1).await;
    let row = &rows[0];
    assert_eq!(row.outcome, "upstream_error", "AC-6");
    assert_eq!(row.error_code.as_deref(), Some("boom"));
    assert_eq!(row.cost_micro_usd, 0);
    assert_eq!(
        upstream.request_count(),
        1,
        "AC-6: a request that produced a response must not be sent again"
    );
}

#[tokio::test]
async fn a_stream_that_breaks_mid_way_is_an_upstream_error_and_is_not_retried() {
    // Two frames, then the socket is closed without the terminating chunk.
    let plan = SsePlan::sse(vec![
        b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"a\"}}]}\n\n".to_vec(),
        b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"b\"}}]}\n\n".to_vec(),
        b"data: [DONE]\n\n".to_vec(),
    ])
    .with_delay(Duration::from_millis(30))
    .aborting_after(2);
    let upstream = SseUpstream::start(plan).await;
    let harness = Harness::start().await;
    let (key, _, _) = seed(&harness, &upstream.base_url, "ds-flash").await;

    // The client gets the frames up to the fault, then the connection breaks.
    let result = stream_interrupted(&harness, &key, "ds-flash").await;
    assert_eq!(
        result.status, 200,
        "headers were already sent before the fault"
    );

    let rows = usage_rows_when(&harness, 1).await;
    let row = &rows[0];
    assert_eq!(
        row.outcome, "upstream_error",
        "a stream cut by the upstream is an upstream error"
    );
    assert_eq!(
        upstream.request_count(),
        1,
        "AC-6: no retry after bytes have been streamed"
    );
}

// ---------------------------------------------------------------------------
// Headers & the request side of the contract
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_stream_response_has_the_sse_headers_and_no_length() {
    let plan = SsePlan::sse(fixture_events());
    let upstream = SseUpstream::start(plan).await;
    let harness = Harness::start().await;
    // A limited key, so the quota headers are actually emitted.
    let mut browser = harness.admin().await;
    let provider_id = harness
        .create_provider(&mut browser, "sse", &upstream.base_url, UPSTREAM_KEY)
        .await;
    let created = harness
        .create_alias(
            &mut browser,
            "ds-flash",
            provider_id,
            "mock-model",
            PRICE_IN,
            Some(PRICE_CACHED),
            PRICE_OUT,
        )
        .await;
    assert_eq!(created.status, 303, "alias create: {}", created.body);
    let (key, key_id) = harness
        .create_key(&mut browser, &KeyFields::default().quota(1_000_000))
        .await;

    let reply = stream(&harness, &key, "ds-flash").await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("content-type"), Some("text/event-stream"));
    assert_eq!(reply.header("cache-control"), Some("no-cache"));
    assert_eq!(reply.header("x-accel-buffering"), Some("no"));
    assert_eq!(
        reply.header("content-length"),
        None,
        "a pass-through body has no known length"
    );
    assert!(
        reply.header("x-request-id").is_some(),
        "the router always answers with its own request id"
    );
    assert_eq!(
        reply.header("x-quota-used-micro-usd"),
        Some("0"),
        "the pre-request window is reported while the cost is still unknown"
    );
    assert_eq!(reply.header("x-quota-limit-micro-usd"), Some("1000000"));

    // Upstream request: identity encoding (a compressed stream would be
    // unparseable for the tee and not byte-identical), the swapped credential and
    // the verbatim client body.
    let requests = upstream.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].header("accept-encoding"),
        Some("identity"),
        "docs/api.md §1: streams are requested uncompressed"
    );
    assert_eq!(
        requests[0].header("authorization"),
        Some(format!("Bearer {UPSTREAM_KEY}").as_str())
    );
    let sent = String::from_utf8_lossy(&requests[0].body).to_string();
    // HYP-452: same contract as `tests/proxy.rs` — the alias is spliced to the
    // target's upstream id, every other byte is the client's.
    assert_eq!(
        sent,
        alias_body("ds-flash").replacen(r#""model":"ds-flash""#, r#""model":"mock-model""#, 1),
        "the request body is forwarded verbatim except `model`"
    );
    assert!(key_id > 0, "the key row exists");
}

#[tokio::test]
async fn usage_with_cached_tokens_is_charged_per_section_7_1() {
    let plan = SsePlan::sse(vec![
        b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":10,\"prompt_tokens_details\":{\"cached_tokens\":4}}}\n\n".to_vec(),
        b"data: [DONE]\n\n".to_vec(),
    ]);
    let upstream = SseUpstream::start(plan).await;
    let harness = Harness::start().await;
    let (key, _, _) = seed(&harness, &upstream.base_url, "ds-flash").await;

    let reply = stream(&harness, &key, "ds-flash").await;
    assert_eq!(reply.status, 200);

    let rows = usage_rows_when(&harness, 1).await;
    // ceil(6*200_000/1e6)=2 + ceil(4*50_000/1e6)=1 + ceil(10*800_000/1e6)=8 = 11
    assert_eq!(rows[0].cost_micro_usd, 11);
    assert_eq!(rows[0].cached_tokens, Some(4));
    assert_eq!(rows[0].usage_source, "upstream");
}

// ---------------------------------------------------------------------------
// HYP-441 AC-3, streaming half — the Go preset rides this same SSE path
// ---------------------------------------------------------------------------

/// `opencode-go` has no streaming code of its own: its row is an ordinary bearer
/// provider, so the only thing worth pinning is that the shared path still holds
/// when the chat base URL is `/go/openai/v1` and the usage row keeps the Go
/// identity (provider, alias, `stream = 1`). The stub rejects a request without
/// `x-opencode-session`, like the real gateway's `400 MissingSessionID` gate.
#[tokio::test]
async fn an_opencode_go_alias_streams_byte_identical_frames_and_logs_the_usage_row() {
    let body: Vec<u8> = fixture_events().concat();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/go/openai/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(400).set_body_raw(
            r#"{"type":"error","error":{"type":"MissingSessionID","message":"missing x-opencode-session"}}"#,
            "application/json",
        ))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/go/openai/v1/chat/completions"))
        .and(header_exists("x-opencode-session"))
        // Highest priority: on equal priority the first mounted mock wins, and the
        // header-less reject mock above is path-only.
        .respond_with(ResponseTemplate::new(200).set_body_raw(body.clone(), "text/event-stream"))
        .with_priority(1)
        .mount(&server)
        .await;

    let harness = Harness::start().await;
    let mut browser = harness.admin().await;
    let provider_id = harness
        .create_provider(
            &mut browser,
            "opencode-go",
            &format!("{}/go/openai/v1", server.uri()),
            UPSTREAM_KEY,
        )
        .await;
    let reply = harness
        .create_alias(
            &mut browser,
            "go-stream",
            provider_id,
            "deepseek-v4.1-flash",
            PRICE_IN,
            Some(PRICE_CACHED),
            PRICE_OUT,
        )
        .await;
    assert_eq!(reply.status, 303, "alias create: {}", reply.body);
    let (key, _) = harness
        .create_key(&mut harness.admin().await, &KeyFields::default())
        .await;

    let reply = stream(&harness, &key, "go-stream").await;
    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.body(),
        body,
        "AC-3: the streamed body must be byte-identical through the Go base URL"
    );
    assert_eq!(
        reply.header("content-type"),
        Some("text/event-stream"),
        "the Go alias answers as a stream"
    );

    let rows = usage_rows_when(&harness, 1).await;
    let row = &rows[0];
    assert_eq!(row.provider_name.as_deref(), Some("opencode-go"));
    assert_eq!(row.alias.as_deref(), Some("go-stream"));
    assert_eq!(row.upstream_model.as_deref(), Some("deepseek-v4.1-flash"));
    assert_eq!(row.stream, 1, "the row records that it was a stream");
    assert_eq!(row.status_code, 200);
}

// ---------------------------------------------------------------------------
// HYP-464 (HYP-461B) — the billing block in the final usage event
// ---------------------------------------------------------------------------

/// A stream whose `usage` event carries the billing block OpenCode Go reports,
/// followed by a `usage` event with **only** token counters: the cost/allowance
/// already reported must not be wiped by the later, poorer event.
fn fixture_events_with_billing() -> Vec<Vec<u8>> {
    vec![
        b"data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"chao\"}}]}\n\n"
            .to_vec(),
        // The event that reports what was billed (inside the Go allowance: cost 0).
        b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":10,\"total_tokens\":20,\"prompt_tokens_details\":{\"cached_tokens\":0},\"cost\":0,\"opencode\":{\"list_cost\":0.000123,\"allowance\":0.0000456,\"billing_source\":\"go\"}}}\n\n"
            .to_vec(),
        // A later usage event with tokens only — no billing block at all.
        b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":10}}\n\n".to_vec(),
        b"data: [DONE]\n\n".to_vec(),
    ]
}

#[tokio::test]
async fn the_billing_block_in_the_last_usage_event_is_logged() {
    let plan = SsePlan::sse(fixture_events_with_billing());
    let upstream = SseUpstream::start(plan.clone()).await;
    let harness = Harness::start().await;
    let (key, key_id, _) = seed(&harness, &upstream.base_url, "go-flash").await;

    let reply = stream(&harness, &key, "go-flash").await;
    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.body(),
        plan.wire_body(),
        "AC-2: the frames are forwarded byte for byte, billing block included"
    );

    let rows = usage_rows_when(&harness, 1).await;
    let row = &rows[0];
    assert_eq!(row.cost_micro_usd, 10, "our price still decides the charge");
    assert_eq!(
        row.upstream_cost_micro_usd,
        Some(0),
        "0 USD from the balance is a report, not 'missing'"
    );
    assert_eq!(row.upstream_list_cost_micro_usd, Some(123));
    assert_eq!(
        row.upstream_allowance_micro_usd,
        Some(46),
        "a later usage event without billing data must not wipe this"
    );
    assert_eq!(row.upstream_billing_source.as_deref(), Some("go"));

    // Quota still settles on our own number only.
    let window = harness
        .window(key_id, "month")
        .await
        .expect("the month window exists");
    assert_eq!(window.used_micro_usd, 10);
    assert_eq!(window.pending_micro_usd, 0);
}

/// A stream that never reports a billing block keeps the four columns NULL.
#[tokio::test]
async fn a_stream_without_a_billing_block_leaves_them_null() {
    let plan = SsePlan::sse(fixture_events());
    let upstream = SseUpstream::start(plan).await;
    let harness = Harness::start().await;
    let (key, _, _) = seed(&harness, &upstream.base_url, "ds-flash").await;

    let reply = stream(&harness, &key, "ds-flash").await;
    assert_eq!(reply.status, 200);

    let rows = usage_rows_when(&harness, 1).await;
    let row = &rows[0];
    assert_eq!(row.upstream_cost_micro_usd, None);
    assert_eq!(row.upstream_allowance_micro_usd, None);
    assert_eq!(row.upstream_billing_source, None);
}
