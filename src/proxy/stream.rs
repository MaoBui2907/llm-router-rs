//! True SSE pass-through (`docs/spec.md §4.2`, `docs/api.md §1`).
//!
//! The body the client receives is the upstream body, byte for byte: every
//! `Bytes` frame from `reqwest` is handed to `Body::from_stream` unchanged, in the
//! same order, without buffering the response and without rewriting a single
//! event. Nothing here can add, drop or reorder a byte — the only thing that
//! reads the body is [`SseUsageTee`], which works on a copy of the line state.
//!
//! ## What is measured
//!
//! * `ttft_ms` — the first time a frame is handed to the HTTP layer for this
//!   response, i.e. the first byte the client can see. `NULL` when the upstream
//!   never produced a frame.
//! * `latency_ms` — from request start to the end of the stream, computed when the
//!   request is finalised.
//!
//! ## Finalising without blocking the stream
//!
//! The `usage_log` row and the quota settlement can only be written once the
//! stream ends, but the response has already left the handler by then. The stream
//! therefore reports its ending over a `oneshot` and a detached task does the
//! database work:
//!
//! * `Completed` — the upstream closed the stream normally → `outcome='ok'`.
//! * `UpstreamFailed` — a transport error mid-stream → `outcome='upstream_error'`,
//!   and the client connection is cut (an error frame ends the body) so a partial
//!   answer is never presented as a complete one.
//! * `ClientClosed` — the body was dropped **before** the terminal `data: [DONE]`
//!   frame was forwarded (the client hung up mid-answer) →
//!   `outcome='client_closed'` (`docs/spec.md §7.3`).
//!
//! A client that reads the whole answer and only then closes the connection is
//! *not* an interrupted request: many clients hang up right after the final frame
//! instead of waiting for the upstream to close the socket. The tee therefore
//! remembers the sentinel ([`SseUsageTee::saw_done`]); a drop after it counts as
//! `Completed` → `outcome='ok'`, and `client_closed` is left meaning a stream that
//! really was cut in the middle.
//!
//! A `usage` block already parsed before the ending is kept in every one of those
//! cases: the router charges what it saw, and only reports
//! `usage_source='missing'` when it never saw one (`docs/schema.md §7.2`).

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Instant;

use axum::body::{Body, Bytes};
use axum::http::StatusCode;
use futures_core::Stream;
use tokio::sync::oneshot;

use crate::cost::{self, Prices, TokenUsage, UpstreamBilling};
use crate::proxy::usage::{Outcome, UsageRecord};
use crate::quota::{self, Reservation};
use crate::state::AppState;

/// Longest SSE line the tee is willing to buffer while looking for its newline.
///
/// A `data:` line carries one event; real providers keep them well under this. A
/// longer line is not a `usage` event, so the tee drops it and resynchronises on
/// the next newline instead of growing without bound.
const MAX_LINE_BYTES: usize = 1024 * 1024;

/// Read-only scan for the `usage` block of an SSE stream.
///
/// It never touches the bytes that are forwarded: [`SseUsageTee::feed`] sees the
/// same slice the client gets and only remembers the last `usage` object it
/// parsed. Providers send that object in the final `data:` event when the client
/// asked for `stream_options.include_usage`; pass-through forbids adding the field
/// ourselves (`docs/spec.md §7.4`).
#[derive(Default)]
pub struct SseUsageTee {
    /// Bytes of the current, not yet terminated line.
    line: Vec<u8>,
    /// Set after an over-long line: skip its remainder up to the next newline.
    skipping: bool,
    usage: Option<TokenUsage>,
    /// What the upstream said it billed (HYP-464). Last non-empty block wins: a
    /// `usage` event that carries only token counters is not evidence that an
    /// earlier event's cost was wrong.
    billing: UpstreamBilling,
    /// Set once the terminal `data: [DONE]` frame went by (HYP-469). A body that is
    /// dropped after it is a finished answer whose client simply hung up early, not
    /// an interrupted stream.
    done: bool,
}

impl SseUsageTee {
    /// Feed one forwarded frame. Does not modify it.
    pub fn feed(&mut self, chunk: &[u8]) {
        let mut rest = chunk;
        while let Some(newline) = rest.iter().position(|byte| *byte == b'\n') {
            let (head, tail) = rest.split_at(newline);
            self.push_segment(head);
            self.end_line();
            rest = &tail[1..];
        }
        self.push_segment(rest);
    }

    /// The `usage` the upstream reported, if any event carried one.
    pub fn usage(&self) -> Option<TokenUsage> {
        self.usage
    }

    /// The billing block the upstream reported, empty when it reported none.
    pub fn billing(&self) -> &UpstreamBilling {
        &self.billing
    }

    /// Whether the terminal `data: [DONE]` frame has already been forwarded.
    ///
    /// The unterminated line buffer is checked too: a provider that ends its stream
    /// with `data: [DONE]` and no trailing newline has still finished the answer.
    pub fn saw_done(&self) -> bool {
        self.done || is_done_sentinel(&self.line)
    }

    fn push_segment(&mut self, segment: &[u8]) {
        if self.skipping || segment.is_empty() {
            return;
        }
        if self.line.len() + segment.len() > MAX_LINE_BYTES {
            self.skipping = true;
            self.line.clear();
            return;
        }
        self.line.extend_from_slice(segment);
    }

    fn end_line(&mut self) {
        if self.skipping {
            self.skipping = false;
            self.line.clear();
            return;
        }
        if is_done_sentinel(&self.line) {
            self.done = true;
        }
        // `usage` and `line` are separate fields, so this borrows two disjoint
        // halves of `self` — no clone of the line buffer.
        parse_line(&mut self.usage, &mut self.billing, &self.line);
        self.line.clear();
    }
}

/// True when `line` is the terminal SSE frame, `data: [DONE]` (LF or CRLF, any
/// spacing after `data:`).
fn is_done_sentinel(line: &[u8]) -> bool {
    let Some(payload) = line.strip_prefix(b"data:") else {
        return false;
    };
    trim_end(trim_start(payload)) == b"[DONE]"
}

/// Interpret one SSE line. Only `data: {json}` can carry usage.
fn parse_line(usage: &mut Option<TokenUsage>, billing: &mut UpstreamBilling, line: &[u8]) {
    if is_done_sentinel(line) {
        return;
    }
    let Some(payload) = line.strip_prefix(b"data:") else {
        return;
    };
    let payload = trim_start(payload);
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(payload) else {
        return;
    };
    // The last event that carries usage wins: OpenAI and DeepSeek both put it in
    // the final event, and a provider that repeats it must not be double-charged.
    if let Some(tokens) = cost::tokens_from_usage(&value) {
        *usage = Some(tokens);
    }
    let reported = cost::billing_from_usage(&value);
    if !reported.is_empty() {
        *billing = reported;
    }
}

fn trim_start(mut bytes: &[u8]) -> &[u8] {
    while let [first, rest @ ..] = bytes {
        if first.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

fn trim_end(mut bytes: &[u8]) -> &[u8] {
    while let [rest @ .., last] = bytes {
        if last.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

/// How a stream ended. Sent from the body to [`finalize`].
enum StreamEnd {
    Completed {
        ttft_ms: Option<i64>,
        usage: Option<TokenUsage>,
        billing: UpstreamBilling,
    },
    UpstreamFailed {
        ttft_ms: Option<i64>,
        usage: Option<TokenUsage>,
        billing: UpstreamBilling,
    },
    ClientClosed {
        ttft_ms: Option<i64>,
        usage: Option<TokenUsage>,
        billing: UpstreamBilling,
    },
}

/// Everything the finaliser needs, captured before the response is returned.
pub struct StreamContext {
    pub request_id: String,
    /// Request start, unix ms — the `usage_log.ts` of this request.
    pub ts: i64,
    pub started: Instant,
    /// Status the client receives (the upstream's).
    pub status: StatusCode,
    pub client_key_id: i64,
    pub key_label: String,
    pub warn_ratio_pct: i64,
    pub quota_limit: Option<i64>,
    pub alias_id: i64,
    pub alias: String,
    pub provider_id: i64,
    pub provider_name: String,
    /// The `(provider, model)` target that served the stream.
    pub model_alias_target_id: Option<i64>,
    /// The pool key that served it (`api_key_last4` hint only).
    pub provider_key_id: Option<i64>,
    pub provider_key_hint: Option<String>,
    pub attempt_count: i64,
    /// JSON trail of the failed attempts that preceded this one.
    pub attempt_trail: Option<String>,
    pub upstream_model: String,
    pub prices: Prices,
    pub reservation: Reservation,
    pub upstream_request_id: Option<String>,
    /// HYP-485: the request's timing carrier, shared with the handler so the
    /// detached finaliser records `quota_settle_us` and emits the same fields.
    pub timings: Arc<crate::timing::RequestTimings>,
}

/// Build the streaming response body for an upstream SSE response.
///
/// Spawns the finaliser before returning, so a client that disconnects a
/// millisecond later still gets a `usage_log` row (`AC-5`).
pub fn body(state: AppState, upstream: reqwest::Response, ctx: StreamContext) -> Body {
    let started = ctx.started;
    let (tx, rx) = oneshot::channel();
    // `tokio::spawn` does not inherit task-locals: re-enter the request's timing
    // scope so `quota::settle` in the finaliser lands in the same carrier.
    let timings = ctx.timings.clone();
    tokio::spawn(crate::timing::scope(timings, finalize(state, ctx, rx)));

    let stream = SsePassThrough {
        inner: Box::pin(upstream.bytes_stream()),
        tee: SseUsageTee::default(),
        started,
        ttft_ms: None,
        signal: Some(tx),
    };
    Body::from_stream(stream)
}

/// The `Stream` handed to axum: forward verbatim, tee on the side.
struct SsePassThrough {
    inner: Pin<Box<dyn Stream<Item = reqwest::Result<Bytes>> + Send + 'static>>,
    tee: SseUsageTee,
    started: Instant,
    ttft_ms: Option<i64>,
    /// `None` once the ending has been reported; `Drop` only speaks while it is
    /// `Some`, so a normal ending and a disconnection cannot both be reported.
    signal: Option<oneshot::Sender<StreamEnd>>,
}

impl SsePassThrough {
    fn send(&mut self, end: StreamEnd) {
        if let Some(tx) = self.signal.take() {
            let _ = tx.send(end);
        }
    }

    fn snapshot(&self) -> (Option<i64>, Option<TokenUsage>, UpstreamBilling) {
        (self.ttft_ms, self.tee.usage(), self.tee.billing().clone())
    }
}

impl Stream for SsePassThrough {
    type Item = Result<Bytes, axum::Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        match this.inner.as_mut().poll_next(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Some(Ok(chunk))) => {
                if this.ttft_ms.is_none() {
                    // The frame is about to be handed to the connection: this is
                    // the first byte the client can see.
                    this.ttft_ms = Some(elapsed_ms(this.started));
                }
                this.tee.feed(&chunk);
                Poll::Ready(Some(Ok(chunk)))
            }
            Poll::Ready(Some(Err(error))) => {
                let (ttft_ms, usage, billing) = this.snapshot();
                this.send(StreamEnd::UpstreamFailed {
                    ttft_ms,
                    usage,
                    billing,
                });
                // Cut the connection rather than ending the body cleanly: a clean
                // end would tell an SSE client the answer is complete.
                Poll::Ready(Some(Err(axum::Error::new(error))))
            }
            Poll::Ready(None) => {
                let (ttft_ms, usage, billing) = this.snapshot();
                this.send(StreamEnd::Completed {
                    ttft_ms,
                    usage,
                    billing,
                });
                Poll::Ready(None)
            }
        }
    }
}

impl Drop for SsePassThrough {
    fn drop(&mut self) {
        if self.signal.is_none() {
            return;
        }
        let (ttft_ms, usage, billing) = self.snapshot();
        if self.tee.saw_done() {
            // HYP-469: the client already received the terminal `data: [DONE]` frame,
            // so the answer is complete — it hung up on the bytes after it (some
            // clients close as soon as they see the sentinel) rather than cutting a
            // stream in the middle. Recording that as `client_closed` turned normal
            // traffic into a warning badge and hid the real interruptions.
            self.send(StreamEnd::Completed {
                ttft_ms,
                usage,
                billing,
            });
            tracing::debug!("client closed after the final SSE frame; stream counted as complete");
            return;
        }
        self.send(StreamEnd::ClientClosed {
            ttft_ms,
            usage,
            billing,
        });
        tracing::debug!("client closed the SSE connection before the upstream finished");
    }
}

/// Settle the quota and write the `usage_log` row of a finished stream.
///
/// Detached: the response has already been handed to the client, and the writer
/// batches the row (`docs/spec.md §7.3`). Every failure is logged, never
/// propagated — there is nobody left to answer.
async fn finalize(state: AppState, ctx: StreamContext, rx: oneshot::Receiver<StreamEnd>) {
    let end = match rx.await {
        Ok(end) => end,
        // The body was dropped without reporting — treat it exactly like a client
        // that hung up, which is the only way to reach that state.
        Err(_) => StreamEnd::ClientClosed {
            ttft_ms: None,
            usage: None,
            billing: UpstreamBilling::default(),
        },
    };

    let (outcome, ttft_ms, tokens, billing, error_code) = match end {
        StreamEnd::Completed {
            ttft_ms,
            usage,
            billing,
        } => (Outcome::Ok, ttft_ms, usage, billing, None),
        StreamEnd::UpstreamFailed {
            ttft_ms,
            usage,
            billing,
        } => (
            Outcome::UpstreamError,
            ttft_ms,
            usage,
            billing,
            Some("upstream_unavailable".to_string()),
        ),
        StreamEnd::ClientClosed {
            ttft_ms,
            usage,
            billing,
        } => (Outcome::ClientClosed, ttft_ms, usage, billing, None),
    };

    let charge = match tokens {
        Some(tokens) => cost::compute(&ctx.prices, &tokens),
        None => cost::Cost::ZERO,
    };
    if charge.cached_clamped {
        tracing::warn!(
            request_id = %ctx.request_id,
            cached = tokens.map(|t| t.cached).unwrap_or(0),
            prompt = tokens.map(|t| t.prompt).unwrap_or(0),
            "upstream reported cached_tokens > prompt_tokens — clamped"
        );
    }

    let usage = quota::settle::Usage::new(charge.micro_usd, tokens.unwrap_or_default().total());
    let latency_ms = elapsed_ms(ctx.started);

    // HYP-492: row first, then the settle command — the writer commits both in
    // one batch transaction and the finaliser awaits the settle ack before it
    // returns, so a disconnect mid-stream still leaves a charged window.
    state
        .usage_writer
        .record(UsageRecord {
            request_id: ctx.request_id.clone(),
            ts: ctx.ts,
            client_key_id: Some(ctx.client_key_id),
            key_label: Some(ctx.key_label.clone()),
            model_alias_id: Some(ctx.alias_id),
            alias: Some(ctx.alias.clone()),
            provider_id: Some(ctx.provider_id),
            provider_name: Some(ctx.provider_name.clone()),
            model_alias_target_id: ctx.model_alias_target_id,
            provider_key_id: ctx.provider_key_id,
            provider_key_hint: ctx.provider_key_hint.clone(),
            attempt_count: ctx.attempt_count,
            attempt_trail: ctx.attempt_trail.clone(),
            upstream_model: Some(ctx.upstream_model.clone()),
            status_code: i64::from(ctx.status.as_u16()),
            outcome,
            stream: true,
            tokens,
            prices: Some(ctx.prices),
            cost_micro_usd: charge.micro_usd,
            upstream: billing.clone(),
            latency_ms,
            ttft_ms,
            error_code,
            upstream_request_id: ctx.upstream_request_id.clone(),
            created_at: state.now(),
        })
        .await;

    if let Err(error) = quota::settle(
        &state.usage_writer,
        &ctx.reservation,
        usage,
        ctx.warn_ratio_pct,
        state.now(),
    )
    .await
    {
        tracing::error!(request_id = %ctx.request_id, error = %error, "cannot settle the quota window of a stream");
    }

    let timings = ctx.timings.snapshot();
    tracing::info!(
        request_id = %ctx.request_id,
        client_key_id = ctx.client_key_id,
        alias = %ctx.alias,
        provider = %ctx.provider_name,
        upstream_model = %ctx.upstream_model,
        status = ctx.status.as_u16(),
        stream = true,
        outcome = outcome.as_str(),
        cost_micro_usd = charge.micro_usd,
        upstream_cost_micro_usd = ?billing.cost_micro_usd,
        billing_source = billing.billing_source.as_deref().unwrap_or("-"),
        total_tokens = usage.total_tokens,
        ttft_ms = ttft_ms.unwrap_or(-1),
        latency_ms,
        db_acquire_us = timings.db_acquire_us,
        tx_begin_immediate_us = timings.tx_begin_immediate_us,
        tx_busy_retries = timings.tx_busy_retries,
        quota_reserve_us = timings.quota_reserve_us,
        quota_settle_us = timings.quota_settle_us,
        key_select_us = timings.key_select_us,
        select_client_key_us = timings.select_client_key_us,
        select_targets_us = timings.select_targets_us,
        "proxied stream"
    );
}

fn elapsed_ms(started: Instant) -> i64 {
    i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_split_across_frames_is_found() {
        let mut tee = SseUsageTee::default();
        tee.feed(b"data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\n\n");
        // The final event is deliberately cut in the middle of the JSON.
        tee.feed(b"data: {\"choices\":[],\"usa");
        assert!(tee.usage().is_none());
        tee.feed(b"ge\":{\"prompt_tokens\":11,\"completion_tokens\":7,");
        tee.feed(b"\"prompt_tokens_details\":{\"cached_tokens\":3}}}\n\n");
        tee.feed(b"data: [DONE]\n\n");
        let usage = tee.usage().expect("usage parsed across frames");
        assert_eq!((usage.prompt, usage.completion, usage.cached), (11, 7, 3));
    }

    #[test]
    fn deepseek_cache_key_and_crlf_are_understood() {
        let mut tee = SseUsageTee::default();
        tee.feed(b"event: message\r\ndata: {\"usage\":{\"prompt_tokens\":9,\"completion_tokens\":2,\"prompt_cache_hit_tokens\":4}}\r\n\r\n");
        let usage = tee.usage().expect("deepseek usage");
        assert_eq!((usage.prompt, usage.completion, usage.cached), (9, 2, 4));
    }

    #[test]
    fn a_stream_without_usage_reports_none() {
        let mut tee = SseUsageTee::default();
        tee.feed(b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n");
        tee.feed(b"data: [DONE]\n\n");
        assert!(tee.usage().is_none(), "no usage must never be invented");
    }

    #[test]
    fn non_data_lines_and_bad_json_are_ignored() {
        let mut tee = SseUsageTee::default();
        tee.feed(b": keep-alive comment\n");
        tee.feed(b"event: ping\ndata: not-json\n");
        tee.feed(b"data:{\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":1}}\n\n");
        assert!(
            tee.usage().is_some(),
            "the compact `data:{{` form is valid SSE"
        );
    }

    #[test]
    fn the_last_usage_event_wins() {
        let mut tee = SseUsageTee::default();
        tee.feed(b"data: {\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":1}}\n\n");
        tee.feed(b"data: {\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":6}}\n\n");
        let usage = tee.usage().unwrap();
        assert_eq!((usage.prompt, usage.completion), (5, 6));
    }

    #[test]
    fn an_over_long_line_is_skipped_and_the_tee_resynchronises() {
        let mut tee = SseUsageTee::default();
        tee.feed(&vec![b'x'; MAX_LINE_BYTES + 10]);
        tee.feed(b"\n");
        tee.feed(b"data: {\"usage\":{\"prompt_tokens\":2,\"completion_tokens\":3}}\n\n");
        let usage = tee.usage().expect("tee resumes after a skipped line");
        assert_eq!((usage.prompt, usage.completion), (2, 3));
    }

    // HYP-469 — the tee must be able to tell "the answer finished and the client
    // closed on its own" from "the client cut the stream in the middle".

    #[test]
    fn the_done_sentinel_is_recognised_across_frames_and_line_endings() {
        let mut tee = SseUsageTee::default();
        tee.feed(b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n");
        assert!(!tee.saw_done(), "content alone must not end the stream");
        // The sentinel split in the middle of the token, LF-terminated.
        tee.feed(b"data: [DO");
        assert!(!tee.saw_done(), "a partial sentinel is not the sentinel");
        tee.feed(b"NE]\n\n");
        assert!(tee.saw_done(), "the sentinel was forwarded");

        let mut crlf = SseUsageTee::default();
        crlf.feed(b"data: [DONE]\r\n\r\n");
        assert!(crlf.saw_done(), "CRLF sentinels count too");
    }

    #[test]
    fn an_unterminated_sentinel_still_counts_as_the_end() {
        // Some providers close the stream with the sentinel and no trailing newline;
        // the line stays buffered instead of being ended.
        let mut tee = SseUsageTee::default();
        tee.feed(b"data: [DONE]");
        assert!(tee.saw_done(), "an unterminated sentinel ends the answer");
    }

    #[test]
    fn a_lookalike_line_is_not_the_sentinel() {
        let mut tee = SseUsageTee::default();
        tee.feed(b"data: [DONE] trailing\n\n");
        tee.feed(b": data: [DONE]\n\n");
        tee.feed(b"data: {\"choices\":[]}\n\n");
        assert!(
            !tee.saw_done(),
            "only the exact terminal frame ends the stream"
        );
    }
}
