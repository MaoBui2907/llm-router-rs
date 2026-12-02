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
//! ```
//!
//! Task T1 (HYP-305) delivers exactly this platform layer plus `/healthz` and
//! `/readyz`. The proxy (`proxy/`), admin (`admin/`), `middleware/`, `domain/`,
//! `templates/` and `static/` directories arrive with T2–T6.

pub mod config;
pub mod crypto;
pub mod db;
pub mod state;

pub use config::{Config, ConfigError, MasterKey};
pub use state::AppState;
