//! Batched `usage_log` writer (`docs/spec.md §7.3`, `docs/schema.md §7`).
//!
//! Every proxied request produces one [`UsageRecord`]. The proxy does not write
//! it inline: it hands the record to this writer over an `mpsc` channel and moves
//! on, so the client's response never waits for a database round-trip. The writer
//! task groups records — up to [`BATCH_MAX`] rows or `ROUTER_USAGE_FLUSH_MS`
//! (default 250 ms) — and commits them in **one** `BEGIN IMMEDIATE` transaction.
//!
//! ## What is in the transaction
//!
//! `docs/spec.md §7.3` draws the batch as `INSERT usage_log` + `UPDATE
//! quota_window`. Since HYP-492 the writer owns both sides: `quota::settle` and
//! `quota::release` (plus `client_key.last_used_at` and the once-per-period
//! `quota_window.warned_at` stamp) are commands on the same queue and execute in
//! the **same** `BEGIN IMMEDIATE` transaction as the `INSERT`s.
//!
//! * A settle command carries a `oneshot` acknowledgement. The window view is
//!   read inside the transaction after its UPDATE and sent **after the commit**,
//!   so the non-stream response still waits for its own charge before emitting
//!   `x-quota-used-micro-usd` / `x-quota-warning`; the next request's 429 guard
//!   therefore still sees the committed `used_micro_usd`.
//! * A release command also waits for its acknowledgement.
//! * A batch that contains a waiter (settle, release, flush or shutdown) is
//!   written **immediately** — no request ever waits for `ROUTER_USAGE_FLUSH_MS`.
//! * `quota::reserve` stays synchronous (`BEGIN IMMEDIATE` before the upstream
//!   call): admission must stay atomic across concurrent requests.
//!
//! ## Failure behaviour
//!
//! * Queue full (or writer gone) → the record, settle or release is written
//!   inline, synchronously, in its own transaction, so a burst cannot silently
//!   drop logs or quota charges (`§7.3`).
//! * A settle/release that cannot be acknowledged (writer died mid-command) is
//!   retried inline once so quota accounting is never lost.
//! * A row that SQLite rejects (e.g. a FK to a row deleted in between) is logged
//!   and skipped; the rest of the batch still commits.
//! * A crash loses at most the batch in flight — accepted by `§7.3`.

use std::time::Duration;

use sqlx::SqlitePool;
use tokio::sync::{mpsc, oneshot};

use crate::cost::{Prices, TokenUsage, UpstreamBilling, MAX_TOKENS_PER_FIELD};
use crate::quota::{Reservation, Usage, WindowView};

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

struct SettleRequest {
    reservation: Reservation,
    usage: Usage,
    warn_ratio_pct: i64,
    now_ms: i64,
    ack: oneshot::Sender<Result<WindowView, sqlx::Error>>,
}

struct ReleaseRequest {
    reservation: Reservation,
    now_ms: i64,
    ack: oneshot::Sender<Result<(), sqlx::Error>>,
}

enum QuotaOp {
    Settle(SettleRequest),
    Release(ReleaseRequest),
}

enum Command {
    Record(Box<UsageRecord>),
    Settle(SettleRequest),
    Release(ReleaseRequest),
    /// Commit everything queued before this point, then acknowledge.
    Flush(oneshot::Sender<()>),
    /// Commit and stop.
    Shutdown(oneshot::Sender<()>),
}

/// Commands collected for one `BEGIN IMMEDIATE` batch.
struct Batch {
    rows: Vec<UsageRecord>,
    quota: Vec<QuotaOp>,
    /// Flush / shutdown barriers that resolve after the batch commits.
    acks: Vec<oneshot::Sender<()>>,
}

impl Batch {
    fn new() -> Self {
        Self {
            rows: Vec::with_capacity(BATCH_MAX),
            quota: Vec::new(),
            acks: Vec::new(),
        }
    }

    /// Add one command. Returns `true` when the batch must be written now: a
    /// quota command carries a waiter, and flush/shutdown must not linger in the
    /// 250 ms collection window.
    fn push(&mut self, command: Command, stop: &mut bool) -> bool {
        match command {
            Command::Record(record) => {
                self.rows.push(*record);
                false
            }
            Command::Settle(request) => {
                self.quota.push(QuotaOp::Settle(request));
                true
            }
            Command::Release(request) => {
                self.quota.push(QuotaOp::Release(request));
                true
            }
            Command::Flush(ack) => {
                self.acks.push(ack);
                true
            }
            Command::Shutdown(ack) => {
                self.acks.push(ack);
                *stop = true;
                true
            }
        }
    }

    fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.quota.is_empty() && self.acks.is_empty()
    }

    fn is_full(&self) -> bool {
        self.rows.len() + self.quota.len() >= BATCH_MAX
    }
}

enum QuotaAck {
    Settle(
        oneshot::Sender<Result<WindowView, sqlx::Error>>,
        Result<WindowView, sqlx::Error>,
    ),
    Release(
        oneshot::Sender<Result<(), sqlx::Error>>,
        Result<(), sqlx::Error>,
    ),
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

    /// Charge a reservation through the batch writer and wait for the commit's
    /// acknowledgement (HYP-492).
    ///
    /// A full queue or a dead writer settles inline in its own transaction, and
    /// a command whose acknowledgement was dropped is retried inline once.
    pub async fn settle(
        &self,
        reservation: &Reservation,
        usage: Usage,
        warn_ratio_pct: i64,
        now_ms: i64,
    ) -> Result<WindowView, sqlx::Error> {
        let (ack, rx) = oneshot::channel();
        let command = Command::Settle(SettleRequest {
            reservation: *reservation,
            usage,
            warn_ratio_pct,
            now_ms,
            ack,
        });
        let queued = enqueue_or_inline(&self.tx, &self.pool, command, "quota settle").await;
        match rx.await {
            Ok(result) => result,
            Err(_) if queued => {
                tracing::warn!(
                    "usage writer dropped the quota settle acknowledgement — settling inline"
                );
                settle_inline(&self.pool, reservation, usage, warn_ratio_pct, now_ms).await
            }
            Err(_) => Err(sqlx::Error::Protocol(
                "inline quota settle returned no result".to_string(),
            )),
        }
    }

    /// Release a reservation through the same queue and wait for the commit.
    pub async fn release(&self, reservation: &Reservation, now_ms: i64) -> Result<(), sqlx::Error> {
        let (ack, rx) = oneshot::channel();
        let command = Command::Release(ReleaseRequest {
            reservation: *reservation,
            now_ms,
            ack,
        });
        let queued = enqueue_or_inline(&self.tx, &self.pool, command, "quota release").await;
        match rx.await {
            Ok(result) => result,
            Err(_) if queued => {
                tracing::warn!(
                    "usage writer dropped the quota release acknowledgement — releasing inline"
                );
                release_inline(&self.pool, reservation, now_ms).await
            }
            Err(_) => Err(sqlx::Error::Protocol(
                "inline quota release returned no result".to_string(),
            )),
        }
    }

    /// Wait until every record and quota command enqueued before this call is
    /// committed.
    ///
    /// The proxy never calls this for a request — it exists for graceful shutdown
    /// and for tests that assert on rows immediately after a response.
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

/// Try to enqueue `command`; on a full queue or a closed channel execute it
/// inline and return `false`.
async fn enqueue_or_inline(
    tx: &mpsc::Sender<Command>,
    pool: &SqlitePool,
    command: Command,
    what: &str,
) -> bool {
    match tx.try_send(command) {
        Ok(()) => true,
        Err(mpsc::error::TrySendError::Full(command)) => {
            tracing::warn!(what, "usage queue is full — writing {what} inline");
            inline(pool, command).await;
            false
        }
        Err(mpsc::error::TrySendError::Closed(command)) => {
            tracing::warn!(what, "usage writer is gone — writing {what} inline");
            inline(pool, command).await;
            false
        }
    }
}

/// Execute one command outside the writer task, in its own transaction. Used
/// only for the queue-full / dead-writer fallback.
async fn inline(pool: &SqlitePool, command: Command) {
    let mut batch = Batch::new();
    let mut stop = false;
    batch.push(command, &mut stop);
    write_batch(pool, &mut batch).await;
}

async fn settle_inline(
    pool: &SqlitePool,
    reservation: &Reservation,
    usage: Usage,
    warn_ratio_pct: i64,
    now_ms: i64,
) -> Result<WindowView, sqlx::Error> {
    let mut conn = crate::db::begin_immediate(pool).await?;
    match crate::quota::apply_settle(&mut conn, reservation, usage, warn_ratio_pct, now_ms).await {
        Ok(view) => {
            crate::db::commit(conn).await?;
            Ok(view)
        }
        Err(error) => {
            conn.rollback().await;
            Err(error)
        }
    }
}

async fn release_inline(
    pool: &SqlitePool,
    reservation: &Reservation,
    now_ms: i64,
) -> Result<(), sqlx::Error> {
    let mut conn = crate::db::begin_immediate(pool).await?;
    match crate::quota::apply_release(&mut conn, reservation, now_ms).await {
        Ok(()) => crate::db::commit(conn).await,
        Err(error) => {
            conn.rollback().await;
            Err(error)
        }
    }
}

async fn run(pool: SqlitePool, mut rx: mpsc::Receiver<Command>, flush: Duration) {
    loop {
        let Some(first) = rx.recv().await else {
            tracing::debug!("usage writer stopped");
            break;
        };

        let mut batch = Batch::new();
        let mut stop = false;
        let mut closed = false;
        let mut immediate = batch.push(first, &mut stop);

        // Only ordinary records wait for the batch window. A quota command that
        // carries an acknowledgement, a flush or a shutdown flushes right away.
        if !immediate && !stop && !batch.is_full() {
            let deadline = tokio::time::sleep(flush);
            tokio::pin!(deadline);
            loop {
                tokio::select! {
                    maybe = rx.recv() => match maybe {
                        Some(command) => {
                            immediate = batch.push(command, &mut stop);
                            if immediate || stop || batch.is_full() {
                                break;
                            }
                        }
                        None => {
                            closed = true;
                            break;
                        }
                    },
                    () = &mut deadline => break,
                }
            }
        }

        // Coalesce everything already queued into this transaction (concurrent
        // settles share one commit) without waiting for the flush timer.
        while !stop && !batch.is_full() {
            match rx.try_recv() {
                Ok(command) => {
                    batch.push(command, &mut stop);
                }
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    closed = true;
                    break;
                }
            }
        }

        if !batch.is_empty() {
            write_batch(&pool, &mut batch).await;
        }
        if stop || closed {
            tracing::debug!("usage writer stopped");
            break;
        }
    }
}

/// Commit one batch in a single `BEGIN IMMEDIATE` transaction: every queued
/// `usage_log` row, then every queued quota settle/release in arrival order. A
/// rejected row is logged and skipped so it cannot take the rest of the batch
/// with it; settle/release acknowledgements are resolved only after the commit.
async fn write_batch(pool: &SqlitePool, batch: &mut Batch) {
    let rows = std::mem::take(&mut batch.rows);
    let quota_ops = std::mem::take(&mut batch.quota);
    let flush_acks = std::mem::take(&mut batch.acks);

    if rows.is_empty() && quota_ops.is_empty() {
        for ack in flush_acks {
            let _ = ack.send(());
        }
        return;
    }

    let mut conn = match crate::db::begin_immediate(pool).await {
        Ok(conn) => conn,
        Err(error) => {
            tracing::error!(
                rows = rows.len(),
                quota_ops = quota_ops.len(),
                error = %error,
                "cannot start the usage batch transaction"
            );
            for op in quota_ops {
                let message = format!("cannot start the usage batch transaction: {error}");
                match op {
                    QuotaOp::Settle(req) => {
                        let _ = req.ack.send(Err(sqlx::Error::Protocol(message)));
                    }
                    QuotaOp::Release(req) => {
                        let _ = req.ack.send(Err(sqlx::Error::Protocol(message)));
                    }
                }
            }
            for ack in flush_acks {
                let _ = ack.send(());
            }
            return;
        }
    };

    let mut written = 0usize;
    for row in &rows {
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

    let mut outcomes = Vec::with_capacity(quota_ops.len());
    for op in quota_ops {
        match op {
            QuotaOp::Settle(req) => {
                let result = crate::quota::apply_settle(
                    &mut conn,
                    &req.reservation,
                    req.usage,
                    req.warn_ratio_pct,
                    req.now_ms,
                )
                .await;
                if let Err(error) = &result {
                    tracing::error!(
                        error = %error,
                        "cannot settle a quota window in the usage batch"
                    );
                }
                outcomes.push(QuotaAck::Settle(req.ack, result));
            }
            QuotaOp::Release(req) => {
                let result =
                    crate::quota::apply_release(&mut conn, &req.reservation, req.now_ms).await;
                if let Err(error) = &result {
                    tracing::error!(
                        error = %error,
                        "cannot release a quota reservation in the usage batch"
                    );
                }
                outcomes.push(QuotaAck::Release(req.ack, result));
            }
        }
    }

    // `begin_immediate` retried while the write lock was held elsewhere, and a
    // connection whose transaction cannot be closed is closed instead of pooled
    // (`HYP-473`), so a lost lock can only cost this batch — not the next request.
    match crate::db::commit(conn).await {
        Ok(()) => {
            tracing::debug!(
                rows = written,
                quota_ops = outcomes.len(),
                "usage batch committed"
            );
            for outcome in outcomes {
                match outcome {
                    QuotaAck::Settle(ack, result) => {
                        let _ = ack.send(result);
                    }
                    QuotaAck::Release(ack, result) => {
                        let _ = ack.send(result);
                    }
                }
            }
        }
        Err(error) => {
            tracing::error!(error = %error, "cannot commit the usage batch");
            for outcome in outcomes {
                let message = format!("cannot commit the usage batch: {error}");
                match outcome {
                    QuotaAck::Settle(ack, _) => {
                        let _ = ack.send(Err(sqlx::Error::Protocol(message)));
                    }
                    QuotaAck::Release(ack, _) => {
                        let _ = ack.send(Err(sqlx::Error::Protocol(message)));
                    }
                }
            }
        }
    }

    for ack in flush_acks {
        let _ = ack.send(());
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

    #[tokio::test]
    async fn flush_drains_queued_settle_and_release_commands() {
        let dir = tempfile::TempDir::new().unwrap();
        let pool = crate::db::open_and_migrate(&dir.path().join("router.db"))
            .await
            .expect("db boots");
        sqlx::query(
            "INSERT INTO client_key (id, key_id, label, secret_hash, hint, created_at, updated_at) \
             VALUES (1, 'kid-1', 'laptop', 'hash', 'abcd', 0, 0)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO quota_window (client_key_id, period_kind, period_start, period_end, \
                                      used_micro_usd, pending_micro_usd, used_tokens, \
                                      used_requests, updated_at) \
             VALUES (1, 'month', 0, 1_000, 0, 50, 0, 0, 0)",
        )
        .execute(&pool)
        .await
        .unwrap();

        // A 1 h flush window: only the waiter's command can flush it immediately.
        let writer = Writer::spawn(pool.clone(), Duration::from_secs(3600));
        let before = WindowView {
            period_start: 0,
            period_end: 1_000,
            used_micro_usd: 0,
            pending_micro_usd: 50,
            used_tokens: 0,
            used_requests: 0,
        };
        let settle_reservation = Reservation {
            client_key_id: 1,
            period: crate::quota::Period::Month,
            period_start: 0,
            period_end: 1_000,
            est_micro_usd: 50,
            limit_micro_usd: Some(100),
            before,
        };
        let release_reservation = Reservation {
            est_micro_usd: 7,
            ..settle_reservation
        };

        // Queue both commands behind the writer's back (no direct await), then
        // flush: Flush must drain quota commands as well as usage rows.
        let (settle_ack, settle_rx) = oneshot::channel();
        writer
            .tx
            .try_send(Command::Settle(SettleRequest {
                reservation: settle_reservation,
                usage: Usage::new(90, 20),
                warn_ratio_pct: 80,
                now_ms: 100,
                ack: settle_ack,
            }))
            .unwrap();
        let (release_ack, release_rx) = oneshot::channel();
        writer
            .tx
            .try_send(Command::Release(ReleaseRequest {
                reservation: release_reservation,
                now_ms: 101,
                ack: release_ack,
            }))
            .unwrap();
        writer.record(record("after-quota", 0)).await;

        tokio::time::timeout(Duration::from_secs(2), writer.flush())
            .await
            .expect("flush must not wait for the 1 h timer");
        let view = settle_rx.await.unwrap().expect("settle acked");
        assert_eq!(view.used_micro_usd, 90);
        assert_eq!(view.pending_micro_usd, 0);
        assert_eq!(view.used_requests, 1);
        release_rx.await.unwrap().expect("release acked");

        let (used, pending, warned, last_used): (i64, i64, Option<i64>, Option<i64>) =
            sqlx::query_as(
                "SELECT w.used_micro_usd, w.pending_micro_usd, w.warned_at, k.last_used_at \
                   FROM quota_window w JOIN client_key k ON k.id = w.client_key_id \
                  WHERE k.id = 1",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!((used, pending), (90, 0));
        assert_eq!(warned, Some(100), "90/100 crosses the 80% warning ratio");
        assert_eq!(
            last_used,
            Some(100),
            "client_key.last_used_at set in the batch"
        );
        let rows: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM usage_log WHERE request_id = 'after-quota'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(rows, 1, "same flush committed the enqueued row");
        writer.shutdown().await;
    }

    #[tokio::test]
    async fn dead_writer_falls_back_to_inline_settle_and_release() {
        let dir = tempfile::TempDir::new().unwrap();
        let pool = crate::db::open_and_migrate(&dir.path().join("router.db"))
            .await
            .expect("db boots");
        sqlx::query(
            "INSERT INTO client_key (id, key_id, label, secret_hash, hint, created_at, updated_at) \
             VALUES (1, 'kid-1', 'laptop', 'hash', 'abcd', 0, 0)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO quota_window (client_key_id, period_kind, period_start, period_end, \
                                      used_micro_usd, pending_micro_usd, used_tokens, \
                                      used_requests, updated_at) \
             VALUES (1, 'month', 0, 1_000, 0, 50, 0, 0, 0)",
        )
        .execute(&pool)
        .await
        .unwrap();

        let writer = Writer::spawn(pool.clone(), Duration::from_secs(3600));
        writer.shutdown().await;
        let before = WindowView {
            period_start: 0,
            period_end: 1_000,
            used_micro_usd: 0,
            pending_micro_usd: 50,
            used_tokens: 0,
            used_requests: 0,
        };
        let base = Reservation {
            client_key_id: 1,
            period: crate::quota::Period::Month,
            period_start: 0,
            period_end: 1_000,
            est_micro_usd: 20,
            limit_micro_usd: Some(100),
            before,
        };

        // The writer task is gone: both commands must still commit inline.
        crate::quota::release(&writer, &base, 90).await;
        let settle_reservation = Reservation {
            est_micro_usd: 30,
            ..base
        };
        let view = crate::quota::settle(&writer, &settle_reservation, Usage::new(90, 20), 80, 100)
            .await
            .expect("inline settle commits");
        assert_eq!(view.used_micro_usd, 90);
        assert_eq!(view.pending_micro_usd, 0);
        writer.record(record("dead-writer", 0)).await;

        let (used, pending, warned, last_used): (i64, i64, Option<i64>, Option<i64>) =
            sqlx::query_as(
                "SELECT w.used_micro_usd, w.pending_micro_usd, w.warned_at, k.last_used_at \
                   FROM quota_window w JOIN client_key k ON k.id = w.client_key_id \
                  WHERE k.id = 1",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!((used, pending), (90, 0));
        assert_eq!(warned, Some(100));
        assert_eq!(last_used, Some(100));
        let rows: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM usage_log WHERE request_id = 'dead-writer'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(rows, 1, "a dead writer records the row inline");
    }
}
