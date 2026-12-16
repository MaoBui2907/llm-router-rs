//! `llm-router` — OpenAI-compatible LLM proxy with an admin dashboard.
//!
//! Module layout follows `docs/spec.md §2`:
//!
//! ```text
//! main.rs      bootstrap: config, tracing, db, migrate, router, graceful shutdown
//! config.rs    env -> Config (fail-fast, master key length checked)
//! state.rs     AppState: pool, http client, crypto, key cache, usage writer handle
//! db/          pool builder (WAL, busy_timeout, foreign_keys) and migrations
//! crypto/      AES-256-GCM seal/open (AAD), argon2 hash/verify, key fingerprint cache
//! clock.rs     injectable "now" so quota tests can travel a period forward
//! client_key.rs key format, parsing and per-request authentication
//! quota/       cost formula, period windows, synchronous admission, settle
//! ratelimit.rs in-memory token buckets per client key
//! proxy/       the gated /v1/chat/completions pass-through, /v1/models,
//! proxy/stream/ true SSE pass-through (verbatim frames, ttft, usage tee)
//! proxy/usage/ the batched usage_log writer
//! admin/       login/session/CSRF + provider/alias/key CRUD (askama templates)
//! templates/   askama sources compiled into the binary
//! static/      htmx + Bootstrap (vendored) + theme.css + app.js, embedded with include_str!
//! ```
//!
//! T1 (HYP-305) delivered the platform layer plus `/healthz`/`/readyz`. T2
//! (HYP-306) adds `admin/` — login, session, CSRF, and the provider/model-alias
//! CRUD pages with the upstream key sealed at rest. The proxy (`proxy/`) and the
//! remaining `middleware/` layers arrive with T3–T5.
//!
//! T3 (HYP-307) adds the data plane's gate: `client_key` (format + auth),
//! `quota` (period windows, synchronous admission, settle), `cost` (the single
//! implementation of `docs/schema.md §7.1`), `ratelimit` (token buckets) and
//! `proxy` (the gated `/v1/chat/completions` path).
//!
//! T4 (HYP-308) completes the data plane: `GET /v1/models`, the request `model`
//! field used only for routing (the body is forwarded verbatim) and
//! `proxy::usage` — the batched `usage_log` writer that records one row per
//! request with price snapshots, latency and the token counts the upstream
//! actually reported.
//!
//! T5 (HYP-309) makes `stream: true` real: `proxy::stream` forwards every SSE
//! frame with `Body::from_stream` (byte-identical, no buffering), measures
//! `ttft_ms`, tees the stream read-only to pick up the `usage` block and settles
//! the quota + `usage_log` row when the stream ends, when the upstream breaks or
//! when the client hangs up mid-stream (`outcome='client_closed'`; a client that
//! closes after the final `data: [DONE]` frame is a finished stream → `ok`).
//!
//! T6 (HYP-310) closes the operator loop: `admin::dashboard` (the 14-day rollup
//! from `v_usage_daily`), `admin::usage` (`/usage` with filters and a streamed CSV
//! export), `admin::settings` (`/settings` + `/sessions`), `settings` (the global
//! knobs read live from the `setting` table) and `maintenance` (expired-session
//! sweep + the daily `usage_log` retention job).

pub mod admin;
pub mod client_key;
pub mod clock;
pub mod config;
pub mod cost;
pub mod crypto;
pub mod db;
pub mod hot_cache;
pub mod maintenance;
pub mod proxy;
pub mod quota;
pub mod ratelimit;
pub mod routing;
pub mod settings;
pub mod state;
pub mod timing;

pub use config::{Config, ConfigError, MasterKey};
pub use state::AppState;
