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
//! admin/       login/session/CSRF + provider and alias CRUD (askama templates)
//! templates/   askama sources compiled into the binary
//! static/      htmx (vendored) + app.css, embedded with include_str!
//! ```
//!
//! T1 (HYP-305) delivered the platform layer plus `/healthz`/`/readyz`. T2
//! (HYP-306) adds `admin/` — login, session, CSRF, and the provider/model-alias
//! CRUD pages with the upstream key sealed at rest. The proxy (`proxy/`) and the
//! remaining `middleware/` layers arrive with T3–T5.

pub mod admin;
pub mod config;
pub mod crypto;
pub mod db;
pub mod state;

pub use config::{Config, ConfigError, MasterKey};
pub use state::AppState;
