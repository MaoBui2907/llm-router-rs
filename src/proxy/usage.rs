//! Batched `usage_log` writer (`docs/spec.md §7.3`, `docs/schema.md §7`).
//!
//! Every proxied request produces one [`UsageRecord`]. The proxy does not write
//! it inline: it hands the record to this writer over an `mpsc` channel and moves
//! on, so the client's response never waits for a database round-trip. The writer
//! task groups records — up to [`BATCH_MAX`] rows or `ROUTER_USAGE_FLUSH_MS`
//! (default 250 ms) — and commits them in **one** `BEGIN IMMEDIATE` transaction.
//!
//! ## What is in the transaction (and what is deliberately not)
//!
//! `docs/spec.md §7.3` draws the batch as `INSERT usage_log` + `UPDATE
//! quota_window`. Only the `INSERT` is here. Quota accounting stays where T3 put
//! it, in the **synchronous** [`crate::quota::settle`] that runs before the
//! response is built, because:
//!
//! * the response carries `x-quota-used-micro-usd` / `x-quota-warning`, which
//!   must reflect the cost of *this* request — reading it back from a 250 ms
//!   batch would report a stale window;
//! * the 429 guard of the next request reads `used_micro_usd`; leaving the charge
//!   in the queue widens the window in which a spent key still looks fresh.
//!
//! Repeating the `UPDATE` in this batch would charge every request twice, so the
//! split is a correctness decision, not an oversight. Batching is applied to the
//! part that actually grows: `usage_log` has four indexes and one row per
//! request, while `quota_window` is a single small row per key and period.
//!
//! ## Failure behaviour
//!
//! * Queue full (or writer gone) → the record is written inline, synchronously,
//!   so a burst cannot silently drop logs (`§7.3`).
//! * A row that SQLite rejects (e.g. a FK to a row deleted in between) is logged
//!   and skipped; the rest of the batch still commits.
//! * A crash loses at most the batch in flight — accepted by `§7.3`.

use std::time::Duration;

use sqlx::SqlitePool;
use tokio::sync::{mpsc, oneshot};

use crate::cost::{Prices, TokenUsage, UpstreamBilling, MAX_TOKENS_PER_FIELD};

/// Channel depth (`docs/schema.md §7.3`): a burst larger than this is written
/// inline instead of being dropped.
pub const QUEUE_CAPACITY: usize = 4096;

/// Rows per transaction (`§7.3`).
pub const BATCH_MAX: usize = 200;

/// Terminal state of one proxied request (`usage_log.outcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The upstream answered 2xx.
    Ok,
    /// The upstream answered 5xx, or the router could not talk to it.
    UpstreamError,
    /// The upstream answered 4xx: the client's request was rejected upstream.
    ClientError,
    /// The client hung up mid-stream (T5).
    ClientClosed,
    /// The router itself failed after the request was admitted.
    InternalError,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::UpstreamError => "upstream_error",
            Outcome::ClientError => "client_error",
            Outcome::ClientClosed => "client_closed",
            Outcome::InternalError => "internal_error",
        }
    }
}

/// One `usage_log` row, built by the proxy from what it actually observed.
///
/// Deliberately contains **no** prompt or completion text: the table has no body
/// column and nothing here can leak one (`docs/schema.md §7`).
#[derive(Debug, Clone)]
pub struct UsageRecord {
    /// uuid v7, also returned as `x-request-id`.
    pub request_id: String,
    /// Request start, unix ms.
    pub ts: i64,
    pub client_key_id: Option<i64>,
    pub key_label: Option<String>,
    pub model_alias_id: Option<i64>,
    /// Alias the client asked for (the snapshot, not the live row).
    pub alias: Option<String>,
    pub provider_id: Option<i64>,
    pub provider_name: Option<String>,
    /// The `(provider, model)` target that served (or last failed) the request
    /// (`docs/routing.md §8`): with retries, the provider alone no longer says
    /// which mapping was used.
    pub model_alias_target_id: Option<i64>,
    /// The pool key that served (or last failed) the request.
    pub provider_key_id: Option<i64>,
    /// `api_key_last4` snapshot — survives the key being archived, and is the only
    /// part of a credential this table may ever hold.
    pub provider_key_hint: Option<String>,
    /// Attempts spent on the request, `1` when no retry happened (AC-7).
    pub attempt_count: i64,
    /// JSON trail of the **failed** attempts, `None` when `attempt_count = 1`
    /// (`docs/routing.md §7.1`).
    pub attempt_trail: Option<String>,
    pub upstream_model: Option<String>,
    /// Status returned to the client.
    pub status_code: i64,
    pub outcome: Outcome,
    pub stream: bool,
    /// `None` when the upstream reported no `usage` block (`usage_source='missing'`).
    pub tokens: Option<TokenUsage>,
    /// Prices snapshot: a later price edit must not rewrite this row's cost.
    pub prices: Option<Prices>,
    pub cost_micro_usd: i64,
    /// What the **upstream itself** reported for this request (HYP-464,
    /// `migrations/0007_usage_upstream_cost.sql`). All-`None` when it reported
    /// nothing — never a zero-filled guess, and never added to
    /// [`UsageRecord::cost_micro_usd`].
    pub upstream: UpstreamBilling,
    pub latency_ms: i64,
    /// Only a stream can report this; `None` otherwise (`docs/schema.md §7`).
    pub ttft_ms: Option<i64>,
    /// Our error code or the upstream's `error.code`.
    pub error_code: Option<String>,
    /// The upstream's own `x-request-id`, when it sent one.
    pub upstream_request_id: Option<String>,
    pub created_at: i64,
}

impl UsageRecord {
    pub fn usage_source(&self) -> &'static str {
        if self.tokens.is_some() {
            "upstream"
        } else {
            "missing"
        }
    }
}

/// Handle to the writer task. Cloning shares the same queue.
#[derive(Clone)]
pub struct Writer {
    tx: mpsc::Sender<Command>,
    pool: SqlitePool,
}

enum Command {
    Record(Box<UsageRecord>),
    /// Commit everything queued before this point, then acknowledge.
    Flush(oneshot::Sender<()>),
    /// Commit and stop.
    Shutdown(oneshot::Sender<()>),
}

impl Writer {
    /// Start the writer task. `flush` comes from `ROUTER_USAGE_FLUSH_MS`.
    pub fn spawn(pool: SqlitePool, flush: Duration) -> Self {
        let (tx, rx) = mpsc::channel(QUEUE_CAPACITY);
        tokio::spawn(run(pool.clone(), rx, flush));
        Self { tx, pool }
    }

    /// Enqueue one record. Never fails: a full queue or a dead writer falls back
    /// to an inline insert so the log is not lost (`§7.3`).
    pub async fn record(&self, record: UsageRecord) {
        match self.tx.try_send(Command::Record(Box::new(record))) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(command)) => {
                tracing::warn!("usage queue is full — writing the record inline");
                inline(&self.pool, command).await;
            }
            Err(mpsc::error::TrySendError::Closed(command)) => {
                tracing::warn!("usage writer is gone — writing the record inline");
                inline(&self.pool, command).await;
            }
        }
    }

    /// Wait until every record enqueued before this call is committed.
    ///
    /// The proxy never calls this — it exists for graceful shutdown and for tests
    /// that assert on rows immediately after a response.
    pub async fn flush(&self) {
        let (tx, rx) = oneshot::channel();
        if self.tx.send(Command::Flush(tx)).await.is_ok() {
            let _ = rx.await;
        }
    }

    /// Commit the queue and stop the task (SIGTERM path).
    pub async fn shutdown(&self) {
        let (tx, rx) = oneshot::channel();
        if self.tx.send(Command::Shutdown(tx)).await.is_ok() {
            let _ = rx.await;
        }
    }
}

async fn inline(pool: &SqlitePool, command: Command) {
    if let Command::Record(record) = command {
        write_batch(pool, &[*record]).await;
    }
}

async fn run(pool: SqlitePool, mut rx: mpsc::Receiver<Command>, flush: Duration) {
    let mut buffer: Vec<UsageRecord> = Vec::with_capacity(BATCH_MAX);
    let mut acks: Vec<oneshot::Sender<()>> = Vec::new();

    loop {
        let Some(first) = rx.recv().await else {
            // All handles dropped: commit anything still buffered, then stop.
            write_batch(&pool, &buffer).await;
            break;
        };

        let mut stop = false;
        match first {
            Command::Record(record) => buffer.push(*record),
            Command::Flush(ack) => acks.push(ack),
            Command::Shutdown(ack) => {
                acks.push(ack);
                stop = true;
            }
        }

        if buffer.is_empty() {
            for ack in acks.drain(..) {
                let _ = ack.send(());
            }
            if stop {
                break;
            }
            continue;
        }

        let deadline = tokio::time::sleep(flush);
        tokio::pin!(deadline);
        let mut closed = false;
        while !stop && buffer.len() < BATCH_MAX {
            tokio::select! {
                maybe = rx.recv() => match maybe {
                    Some(Command::Record(record)) => buffer.push(*record),
                    Some(Command::Flush(ack)) => acks.push(ack),
                    Some(Command::Shutdown(ack)) => {
                        acks.push(ack);
                        stop = true;
                    }
                    None => {
                        closed = true;
                        break;
                    }
                },
                () = &mut deadline => break,
            }
        }

        write_batch(&pool, &buffer).await;
        buffer.clear();
        for ack in acks.drain(..) {
            let _ = ack.send(());
        }
        if stop || closed {
            break;
        }
    }

    tracing::debug!("usage writer stopped");
}

/// Commit `rows` in one transaction. A rejected row is logged and skipped so it
/// cannot take the rest of the batch with it.
async fn write_batch(pool: &SqlitePool, rows: &[UsageRecord]) {
    if rows.is_empty() {
        return;
    }

    let mut conn = match pool.acquire().await {
        Ok(conn) => conn,
        Err(error) => {
            tracing::error!(rows = rows.len(), error = %error, "cannot acquire a connection for the usage batch");
            return;
        }
    };

    if let Err(error) = sqlx::query("BEGIN IMMEDIATE").execute(&mut *conn).await {
        tracing::error!(error = %error, "cannot start the usage batch transaction");
        return;
    }

    let mut written = 0usize;
    for row in rows {
        match insert(&mut conn, row).await {
            Ok(()) => written += 1,
            Err(error) => {
                tracing::error!(
                    request_id = %row.request_id,
                    error = %error,
                    "cannot write a usage_log row — skipped"
                );
            }
        }
    }

    match sqlx::query("COMMIT").execute(&mut *conn).await {
        Ok(_) => tracing::debug!(rows = written, "usage batch committed"),
        Err(error) => {
            tracing::error!(error = %error, "cannot commit the usage batch");
            let _ = sqlx::query("ROLLBACK").execute(&mut *conn).await;
        }
    }
}

async fn insert(conn: &mut sqlx::SqliteConnection, row: &UsageRecord) -> Result<(), sqlx::Error> {
    let prompt = row.tokens.map(|t| clamp_tokens(t.prompt));
    let completion = row.tokens.map(|t| clamp_tokens(t.completion));
    let cached = row.tokens.map(|t| clamp_tokens(t.cached));
    let total = row
        .tokens
        .map(|t| clamp_tokens(t.prompt.saturating_add(t.completion)));

    sqlx::query(
        "INSERT INTO usage_log (
             request_id, ts, client_key_id, key_label, model_alias_id, alias,
             provider_id, provider_name, upstream_model, status_code, outcome, stream,
             prompt_tokens, completion_tokens, cached_tokens, total_tokens,
             price_in_snapshot, price_cached_in_snapshot, price_out_snapshot,
             cost_micro_usd, latency_ms, ttft_ms, usage_source, error_code,
             upstream_request_id, created_at,
             model_alias_target_id, provider_key_id, provider_key_hint,
             attempt_count, attempt_trail,
             upstream_cost_micro_usd, upstream_list_cost_micro_usd,
             upstream_allowance_micro_usd, upstream_billing_source
         ) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
    )
    .bind(&row.request_id)
    .bind(row.ts)
    .bind(row.client_key_id)
    .bind(row.key_label.as_deref())
    .bind(row.model_alias_id)
    .bind(row.alias.as_deref())
    .bind(row.provider_id)
    .bind(row.provider_name.as_deref())
    .bind(row.upstream_model.as_deref())
    .bind(row.status_code)
    .bind(row.outcome.as_str())
    .bind(i64::from(row.stream))
    .bind(prompt)
    .bind(completion)
    .bind(cached)
    .bind(total)
    .bind(row.prices.map(|p| p.input))
    .bind(row.prices.and_then(|p| p.cached_input))
    .bind(row.prices.map(|p| p.output))
    .bind(row.cost_micro_usd.max(0))
    .bind(row.latency_ms.max(0))
    .bind(row.ttft_ms)
    .bind(row.usage_source())
    .bind(row.error_code.as_deref())
    .bind(row.upstream_request_id.as_deref())
    .bind(row.created_at)
    .bind(row.model_alias_target_id)
    .bind(row.provider_key_id)
    .bind(row.provider_key_hint.as_deref())
    .bind(row.attempt_count.clamp(1, 20))
    .bind(row.attempt_trail.as_deref())
    .bind(row.upstream.cost_micro_usd.map(non_negative))
    .bind(row.upstream.list_cost_micro_usd.map(non_negative))
    .bind(row.upstream.allowance_micro_usd.map(non_negative))
    .bind(row.upstream.billing_source.as_deref())
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// The DDL rejects a negative micro-USD charge (U2); the parser already refuses
/// one, so this is defence in depth against a skipped row.
fn non_negative(value: i64) -> i64 {
    value.max(0)
}

/// The DDL caps every token column at `1e8` (and `total_tokens` at `2e8`); a
/// provider that reports more must not turn into a failed INSERT.
fn clamp_tokens(value: i64) -> i64 {
    value.clamp(0, MAX_TOKENS_PER_FIELD)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(request_id: &str, cost: i64) -> UsageRecord {
        UsageRecord {
            request_id: request_id.to_string(),
            ts: 1_700_000_000_000,
            client_key_id: None,
            key_label: Some("laptop".to_string()),
            model_alias_id: None,
            alias: Some("ds-flash".to_string()),
            provider_id: None,
            provider_name: Some("deepseek".to_string()),
            model_alias_target_id: None,
            provider_key_id: None,
            provider_key_hint: None,
            attempt_count: 1,
            attempt_trail: None,
            upstream_model: Some("deepseek-chat".to_string()),
            status_code: 200,
            outcome: Outcome::Ok,
            stream: false,
            tokens: Some(TokenUsage {
                prompt: 10,
                completion: 10,
                cached: 0,
            }),
            prices: Some(Prices::new(200_000, None, 800_000)),
            cost_micro_usd: cost,
            upstream: UpstreamBilling::default(),
            latency_ms: 42,
            ttft_ms: None,
            error_code: None,
            upstream_request_id: None,
            created_at: 1_700_000_000_100,
        }
    }

    #[test]
    fn outcome_strings_match_the_ddl_check() {
        // `usage_log.outcome` CHECK (… IN (…)) — an unlisted value fails the INSERT.
        for outcome in [
            Outcome::Ok,
            Outcome::UpstreamError,
            Outcome::ClientError,
            Outcome::ClientClosed,
            Outcome::InternalError,
        ] {
            assert!(
                [
                    "ok",
                    "upstream_error",
                    "client_error",
                    "client_closed",
                    "internal_error"
                ]
                .contains(&outcome.as_str()),
                "{outcome:?} is not an allowed outcome"
            );
        }
    }

    #[test]
    fn usage_source_reflects_token_presence() {
        let mut row = record("a", 10);
        assert_eq!(row.usage_source(), "upstream");
        row.tokens = None;
        assert_eq!(row.usage_source(), "missing");
    }

    #[test]
    fn tokens_are_clamped_to_the_ddl_bounds() {
        assert_eq!(clamp_tokens(-5), 0);
        assert_eq!(clamp_tokens(i64::MAX), MAX_TOKENS_PER_FIELD);
    }

    #[tokio::test]
    async fn a_flushed_batch_is_committed_and_survives_a_shutdown() {
        let dir = tempfile::TempDir::new().unwrap();
        let pool = crate::db::open_and_migrate(&dir.path().join("router.db"))
            .await
            .expect("db boots");
        let writer = Writer::spawn(pool.clone(), Duration::from_millis(50));

        writer.record(record("batch-1", 10)).await;
        writer.record(record("batch-2", 20)).await;
        writer.flush().await;

        let rows: Vec<(String, i64)> =
            sqlx::query_as("SELECT request_id, cost_micro_usd FROM usage_log ORDER BY request_id")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(
            rows,
            vec![("batch-1".to_string(), 10), ("batch-2".to_string(), 20)]
        );

        // A second flush with nothing queued must not hang (the shutdown barrier).
        writer.record(record("batch-3", 30)).await;
        writer.shutdown().await;
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM usage_log")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 3, "shutdown commits the queued record");
    }
}
