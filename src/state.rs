//! Shared application state and the top-level router (`docs/spec.md §2`).
//!
//! `AppState` is cloned into every request: the fields are all `Arc`-backed or
//! cheap handles, and it owns the pieces the later tasks plug into — the pool,
//! the decrypted-at-use master key, the argon2 verification cache, one
//! `reqwest::Client` (a per-request client would leak connections and defeat the
//! 10 s connect timeout contract), the injectable clock and the in-memory rate
//! limiter.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use sqlx::SqlitePool;

use crate::clock::{Clock, SystemClock};
use crate::config::Config;
use crate::crypto::KeyVerifyCache;
use crate::db;
use crate::hot_cache::HotCache;
use crate::ratelimit::RateLimiter;

/// Upstream connect timeout (`docs/api.md §1`): 10 s, independent of the total
/// request timeout from `ROUTER_UPSTREAM_TIMEOUT_SECS`.
pub const UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Everything a handler needs.
#[derive(Clone)]
pub struct AppState {
    pub pool: SqlitePool,
    pub config: Arc<Config>,
    pub master_key: Arc<crate::config::MasterKey>,
    pub key_cache: Arc<KeyVerifyCache>,
    /// In-process cache for the hot-path SELECTs (HYP-487).
    pub hot_cache: Arc<HotCache>,
    pub http: reqwest::Client,
    /// Time source for every timestamp the router writes (`docs/schema.md §1`).
    /// A trait object because the quota tests must travel to "tomorrow" without
    /// sleeping.
    pub clock: Arc<dyn Clock>,
    /// In-memory per-key token buckets (`docs/spec.md §7.3`).
    pub rate_limiter: Arc<RateLimiter>,
    /// One-time plaintext of a freshly created/rotated client key.
    pub key_reveals: Arc<crate::admin::keys::RevealStore>,
    /// The batched `usage_log` writer (`docs/spec.md §7.3`). Cloning the handle
    /// shares one queue; the writer task owns the single connection it commits on.
    pub usage_writer: crate::proxy::usage::Writer,
    /// Boot instant, unix milliseconds — used by `/readyz` detail and logs.
    pub started_at_ms: i64,
}

impl AppState {
    /// Build the state from a resolved config: create the DB directory, open the
    /// pool, run migrations and construct the HTTP client.
    ///
    /// Returns `Err` on any failure so `main` can exit non-zero — a router that
    /// cannot reach its database must not start listening.
    pub async fn bootstrap(config: Config) -> anyhow::Result<Self> {
        Self::bootstrap_with(config, Arc::new(SystemClock)).await
    }

    /// [`AppState::bootstrap`] with an injected clock — the seam the tests use to
    /// move a key's quota period forward without waiting a month.
    ///
    /// The pool keeps the **production** acquire budget; the integration harness
    /// goes through [`AppState::bootstrap_for_test`] instead (HYP-381).
    pub async fn bootstrap_with(config: Config, clock: Arc<dyn Clock>) -> anyhow::Result<Self> {
        Self::bootstrap_with_tuning(config, clock, db::PoolTuning::Prod).await
    }

    /// Test-only boot: same code path, [`db::PoolTuning::Test`] acquire budget
    /// (HYP-381). A slow runner must not turn into a fake product regression.
    pub async fn bootstrap_for_test(config: Config) -> anyhow::Result<Self> {
        Self::bootstrap_with_tuning(config, Arc::new(SystemClock), db::PoolTuning::Test).await
    }

    /// [`AppState::bootstrap_with`] with an explicit pool acquire budget.
    pub async fn bootstrap_with_tuning(
        config: Config,
        clock: Arc<dyn Clock>,
        tuning: db::PoolTuning,
    ) -> anyhow::Result<Self> {
        if let Some(dir) = config.db_dir() {
            std::fs::create_dir_all(dir)
                .map_err(|e| anyhow::anyhow!("cannot create {}: {e}", dir.display()))?;
        }

        let pool = db::open_with(&config.db_path, tuning).await.map_err(|e| {
            anyhow::anyhow!("cannot open SQLite at {}: {e}", config.db_path.display())
        })?;

        tracing::info!(path = %config.db_path.display(), "running migrations");
        if let Some(dir) = db::migrate_with_snapshot(&pool, &config.db_path).await? {
            tracing::info!(dir = %dir.display(), "pre-migration snapshot kept (docs/routing.md §7.4)");
        }

        // After migrations, before anything can serve a request: `0004` merged
        // rows that described the same upstream, and left ciphertext bound to uids
        // that no longer exist (`provider_key.aad_kind = 'provider_uid'`, sealed
        // headers). Re-seal is impossible in SQL — no master key there — so it
        // happens here and a key that cannot be opened stops the boot instead of
        // 401-ing every proxied request later (`src/db/reconcile.rs`).
        crate::db::reconcile::reconcile_after_merge(&pool, &config.master_key).await?;

        // `docs/schema.md §7.3`: reservations belong to requests that die with the
        // process, so any `pending_micro_usd` still on disk is stale by definition.
        match crate::quota::reset_pending(&pool).await {
            Ok(0) => {}
            Ok(rows) => {
                tracing::warn!(rows, "cleared stale quota reservations from a previous run")
            }
            Err(error) => tracing::error!(error = %error, "cannot clear stale quota reservations"),
        }

        let http = reqwest::Client::builder()
            .connect_timeout(UPSTREAM_CONNECT_TIMEOUT)
            .timeout(config.upstream_timeout)
            .build()
            .map_err(|e| anyhow::anyhow!("cannot build the upstream HTTP client: {e}"))?;

        // Started after migrations so the first batch cannot race the schema, and
        // before the listener so no request can arrive without a sink.
        let usage_writer = crate::proxy::usage::Writer::spawn(pool.clone(), config.usage_flush);

        Ok(Self {
            pool,
            master_key: Arc::new(config.master_key.clone()),
            key_cache: Arc::new(KeyVerifyCache::spec_default()),
            hot_cache: Arc::new(HotCache::spec_default()),
            http,
            started_at_ms: clock.now_ms(),
            clock,
            rate_limiter: Arc::new(RateLimiter::default()),
            key_reveals: Arc::new(crate::admin::keys::RevealStore::default()),
            usage_writer,
            config: Arc::new(config),
        })
    }

    /// Whether the master key holds usable material (`/readyz` crypto probe).
    pub fn master_key_loaded(&self) -> bool {
        self.master_key.is_usable()
    }

    /// "Now" in unix milliseconds from the injected clock.
    pub fn now(&self) -> i64 {
        self.clock.now_ms()
    }

    /// Wait for every queued `usage_log` row and quota `settle`/`release`
    /// command to be committed (HYP-492 — both travel on the writer queue).
    ///
    /// Called by the SIGTERM drain and by tests that assert on the table right
    /// after a response.
    pub async fn flush_usage(&self) {
        self.usage_writer.flush().await;
    }

    /// Database probe (`/readyz`).
    pub async fn db_ready(&self) -> bool {
        db::ping(&self.pool).await.is_ok()
    }
}

/// Current unix time in milliseconds.
///
/// Every timestamp column in `migrations/0001_init.sql` is `INTEGER` unix
/// milliseconds (`docs/schema.md §1`), so this is the only clock helper code
/// should use.
pub fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// The application router: operational endpoints plus the admin dashboard.
///
/// T2 mounts `admin::router()`, T3 mounts the gated `proxy::routes()` (T4 adds
/// `/v1/models` to it). All share the same [`AppState`].
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .merge(crate::admin::router(state.clone()))
        .merge(crate::proxy::routes())
        .with_state(state)
}

#[derive(Serialize)]
struct HealthBody {
    status: &'static str,
}

/// Liveness: `200 {"status":"ok"}`, never touches the database (`docs/api.md`).
async fn healthz() -> impl IntoResponse {
    (StatusCode::OK, Json(HealthBody { status: "ok" }))
}

#[derive(Serialize)]
struct ReadyBody {
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
}

/// Readiness: `200` when `SELECT 1` works **and** the master key is loaded,
/// otherwise `503 {"status":"degraded","reason":"db"|"crypto"}`.
async fn readyz(State(state): State<AppState>) -> Response {
    if !state.db_ready().await {
        tracing::warn!("readiness probe failed: database unavailable");
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(ReadyBody {
                status: "degraded",
                reason: Some("db"),
            }),
        )
            .into_response();
    }

    if !state.master_key_loaded() {
        tracing::warn!("readiness probe failed: master key not loaded");
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(ReadyBody {
                status: "degraded",
                reason: Some("crypto"),
            }),
        )
            .into_response();
    }

    (
        StatusCode::OK,
        Json(ReadyBody {
            status: "ok",
            reason: None,
        }),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::MasterKey;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt as _;
    use tower::ServiceExt as _;

    /// 32 bytes, base64 — the only accepted forms are base64 or 64 hex chars.
    const MASTER_KEY: &str = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=";

    async fn test_state(dir: &tempfile::TempDir) -> AppState {
        let mut env = std::collections::HashMap::new();
        env.insert("ROUTER_MASTER_KEY".to_string(), MASTER_KEY.to_string());
        env.insert(
            "ROUTER_DB_PATH".to_string(),
            dir.path().join("router.db").display().to_string(),
        );
        let config = Config::load(&env).expect("valid test config");
        AppState::bootstrap(config).await.expect("boots")
    }

    async fn call(state: AppState, uri: &str) -> (StatusCode, serde_json::Value) {
        let response = router(state)
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn healthz_is_ok_and_db_free() {
        let dir = tempfile::TempDir::new().unwrap();
        let state = test_state(&dir).await;
        let (status, body) = call(state.clone(), "/healthz").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["status"], "ok");

        // Liveness must not depend on the DB: close the pool and it still passes.
        db::close(state.pool.clone(), Duration::from_secs(5)).await;
        let (status, _) = call(state, "/healthz").await;
        assert_eq!(status, StatusCode::OK, "healthz must not touch the DB");
    }

    #[tokio::test]
    async fn readyz_is_ok_when_db_and_key_are_loaded() {
        let dir = tempfile::TempDir::new().unwrap();
        let state = test_state(&dir).await;
        let (status, body) = call(state, "/readyz").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["status"], "ok");
        assert!(body.get("reason").is_none(), "no reason on success");
    }

    #[tokio::test]
    async fn readyz_reports_db_degraded_after_pool_close() {
        let dir = tempfile::TempDir::new().unwrap();
        let state = test_state(&dir).await;
        db::close(state.pool.clone(), Duration::from_secs(5)).await;

        let (status, body) = call(state, "/readyz").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["status"], "degraded");
        assert_eq!(body["reason"], "db");
    }

    #[tokio::test]
    async fn readyz_reports_crypto_degraded_for_a_zero_key() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut state = test_state(&dir).await;
        state.master_key = Arc::new(MasterKey::new([0u8; 32]));

        let (status, body) = call(state, "/readyz").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["status"], "degraded");
        assert_eq!(body["reason"], "crypto");
    }

    #[test]
    fn now_ms_is_unix_milliseconds() {
        let now = now_ms();
        // 2020-01-01 .. 2100-01-01 in ms: catches a seconds/micros mistake.
        assert!(
            (1_577_836_800_000..4_102_444_800_000).contains(&now),
            "{now}"
        );
    }
}
