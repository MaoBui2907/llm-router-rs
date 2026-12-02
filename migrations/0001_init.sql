-- llm-router-rs — initial schema (MVP v1)
-- Migration 0001. Forward-only. Applied at boot by sqlx::migrate!.
-- All timestamps are INTEGER unix milliseconds (UTC). All money is INTEGER micro-USD (1 USD = 1_000_000).

-- ---------------------------------------------------------------------------
-- admin_user: dashboard login accounts (MVP seeds exactly one 'owner')
-- ---------------------------------------------------------------------------
CREATE TABLE admin_user (
    id                 INTEGER PRIMARY KEY AUTOINCREMENT,
    email              TEXT    NOT NULL COLLATE NOCASE UNIQUE,
    password_hash      TEXT    NOT NULL,                   -- argon2id PHC string
    role               TEXT    NOT NULL DEFAULT 'owner' CHECK (role IN ('owner','admin','viewer')),
    disabled_at        INTEGER,                            -- non-null = cannot log in
    failed_login_count INTEGER NOT NULL DEFAULT 0,
    locked_until       INTEGER,                            -- non-null = brute-force lockout
    last_login_at      INTEGER,
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL
);

-- ---------------------------------------------------------------------------
-- admin_session: DB-backed dashboard sessions (revocable per device)
-- ---------------------------------------------------------------------------
CREATE TABLE admin_session (
    token_hash     TEXT    PRIMARY KEY,                    -- sha256(session token), hex; raw token only in cookie
    admin_user_id  INTEGER NOT NULL REFERENCES admin_user(id) ON DELETE CASCADE,
    csrf_token     TEXT    NOT NULL,                       -- per-session CSRF secret (double-submit)
    created_at     INTEGER NOT NULL,
    last_seen_at   INTEGER NOT NULL,
    expires_at     INTEGER NOT NULL,
    user_agent     TEXT,
    ip             TEXT
) WITHOUT ROWID;
CREATE INDEX ix_admin_session_expires ON admin_session(expires_at);
CREATE INDEX ix_admin_session_user    ON admin_session(admin_user_id);

-- ---------------------------------------------------------------------------
-- provider: upstream OpenAI-compatible endpoints
-- ---------------------------------------------------------------------------
CREATE TABLE provider (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    uid                 TEXT    NOT NULL UNIQUE,            -- uuid v7 sinh app-side TRƯỚC insert; dùng làm AAD (id autoincrement chưa biết khi mã hoá)
    name                TEXT    NOT NULL,                  -- slug [a-z0-9_-]{1,40}, reused only after archive
    display_name        TEXT    NOT NULL,
    base_url            TEXT    NOT NULL,                  -- e.g. https://api.deepseek.com/v1 (no trailing slash)
    api_key_cipher      TEXT    NOT NULL,                  -- v1:base64(nonce12 || ciphertext || tag16)
    api_key_last4       TEXT    NOT NULL,                  -- shown in UI instead of plaintext
    api_key_fingerprint TEXT    NOT NULL,                  -- blake3(plaintext) hex: change detection / audit, not reversible
    extra_headers_json  TEXT    NOT NULL DEFAULT '{}',     -- provider-specific static headers; values encrypted where secret
    enabled             INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0,1)),
    archived_at         INTEGER,                           -- NULL = live; set instead of hard delete (keeps usage_log FK)
    created_at          INTEGER NOT NULL,
    updated_at          INTEGER NOT NULL
);
CREATE UNIQUE INDEX ux_provider_name_live ON provider(name) WHERE archived_at IS NULL;
CREATE INDEX ix_provider_live_enabled ON provider(enabled) WHERE archived_at IS NULL;

-- ---------------------------------------------------------------------------
-- model_alias: what the client sends as "model" -> upstream model + prices
-- ---------------------------------------------------------------------------
CREATE TABLE model_alias (
    id                            INTEGER PRIMARY KEY AUTOINCREMENT,
    alias                         TEXT    NOT NULL,         -- exact string accepted in body "model"
    provider_id                   INTEGER NOT NULL REFERENCES provider(id) ON DELETE RESTRICT,
    upstream_model                TEXT    NOT NULL,         -- e.g. deepseek-chat
    price_in_micro_per_mtok       INTEGER NOT NULL CHECK (price_in_micro_per_mtok >= 0 AND price_in_micro_per_mtok <= 1000000000),        -- uncached input, micro-USD / 1M tokens; <= 1e9 (=1000 USD/1M tok) chặn tràn
    price_cached_in_micro_per_mtok INTEGER CHECK (price_cached_in_micro_per_mtok >= 0 AND price_cached_in_micro_per_mtok <= 1000000000),  -- NULL = không giảm giá cached (dùng price_in); 0 = cached miễn phí
    price_out_micro_per_mtok      INTEGER NOT NULL CHECK (price_out_micro_per_mtok >= 0 AND price_out_micro_per_mtok <= 1000000000),       -- completion
    context_window                INTEGER,                  -- advisory, shown in UI
    enabled                       INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0,1)),
    archived_at                   INTEGER,
    created_at                    INTEGER NOT NULL,
    updated_at                    INTEGER NOT NULL
);
CREATE UNIQUE INDEX ux_model_alias_live ON model_alias(alias) WHERE archived_at IS NULL;
CREATE INDEX ix_model_alias_provider ON model_alias(provider_id);

-- ---------------------------------------------------------------------------
-- client_key: key issued to an API client. Plaintext is shown once, only hash stored.
-- ---------------------------------------------------------------------------
CREATE TABLE client_key (
    id                     INTEGER PRIMARY KEY AUTOINCREMENT,
    key_id                 TEXT    NOT NULL UNIQUE,         -- 12 char base32, public part of sk-lr-<key_id>_<secret>
    label                  TEXT    NOT NULL,
    secret_hash            TEXT    NOT NULL,                -- argon2id PHC of <secret>
    hint                   TEXT    NOT NULL,                -- last 4 chars of secret, for identification in UI
    auth_version           INTEGER NOT NULL DEFAULT 1,      -- bump on rotate/revoke/edit -> invalidates verify cache
    quota_period           TEXT    NOT NULL DEFAULT 'month' CHECK (quota_period IN ('day','month')),
    quota_limit_micro_usd  INTEGER CHECK (quota_limit_micro_usd IS NULL OR quota_limit_micro_usd >= 0), -- NULL = unlimited
    warn_ratio_pct         INTEGER NOT NULL DEFAULT 80 CHECK (warn_ratio_pct BETWEEN 1 AND 100),
    rpm_limit              INTEGER CHECK (rpm_limit IS NULL OR rpm_limit > 0),  -- NULL = unlimited requests/min
    expires_at             INTEGER,                         -- NULL = never
    revoked_at             INTEGER,                         -- non-null = rejected (401)
    last_used_at           INTEGER,
    created_by             INTEGER REFERENCES admin_user(id) ON DELETE SET NULL,
    created_at             INTEGER NOT NULL,
    updated_at             INTEGER NOT NULL
);
CREATE INDEX ix_client_key_live ON client_key(revoked_at) WHERE revoked_at IS NULL;

-- ---------------------------------------------------------------------------
-- quota_window: one row per (key, billing period). Created lazily on first request.
-- ---------------------------------------------------------------------------
CREATE TABLE quota_window (
    client_key_id   INTEGER NOT NULL REFERENCES client_key(id) ON DELETE CASCADE,
    period_kind     TEXT    NOT NULL CHECK (period_kind IN ('day','month')),  -- loại kỳ nằm trong identity: ngày 1 đầu tháng, day và month cùng period_start
    period_start    INTEGER NOT NULL,                       -- start of UTC day/month, unix ms
    period_end      INTEGER NOT NULL,                       -- exclusive
    used_micro_usd  INTEGER NOT NULL DEFAULT 0 CHECK (used_micro_usd >= 0),
    pending_micro_usd INTEGER NOT NULL DEFAULT 0 CHECK (pending_micro_usd >= 0),  -- reservation của request đang bay (admission đồng bộ)
    used_tokens     INTEGER NOT NULL DEFAULT 0,
    used_requests   INTEGER NOT NULL DEFAULT 0,
    warned_at       INTEGER,                                -- set once when warn_ratio crossed
    updated_at      INTEGER NOT NULL,
    PRIMARY KEY (client_key_id, period_kind, period_start)
) WITHOUT ROWID;
CREATE INDEX ix_quota_window_period_end ON quota_window(period_end);

-- ---------------------------------------------------------------------------
-- usage_log: one row per proxied request (append-only; no UPDATE except outcome finalize)
-- ---------------------------------------------------------------------------
CREATE TABLE usage_log (
    id                        INTEGER PRIMARY KEY AUTOINCREMENT,
    request_id                TEXT    NOT NULL UNIQUE,      -- uuid v7, also returned as x-request-id
    ts                        INTEGER NOT NULL,             -- request start, unix ms
    client_key_id             INTEGER REFERENCES client_key(id) ON DELETE SET NULL,
    key_label                 TEXT,                         -- snapshot
    model_alias_id            INTEGER REFERENCES model_alias(id) ON DELETE SET NULL,
    alias                     TEXT,                         -- snapshot of requested model
    provider_id               INTEGER REFERENCES provider(id) ON DELETE SET NULL,
    provider_name             TEXT,                         -- snapshot
    upstream_model            TEXT,                         -- snapshot
    status_code               INTEGER,                      -- HTTP status returned to client
    outcome                   TEXT    NOT NULL DEFAULT 'ok'
        CHECK (outcome IN ('ok','upstream_error','client_error','client_closed','internal_error')),
    stream                    INTEGER NOT NULL DEFAULT 0 CHECK (stream IN (0,1)),
    prompt_tokens             INTEGER CHECK (prompt_tokens IS NULL OR (prompt_tokens >= 0 AND prompt_tokens <= 100000000)),        -- NULL when provider returned no usage; <= 1e8 chặn tràn
    completion_tokens         INTEGER CHECK (completion_tokens IS NULL OR (completion_tokens >= 0 AND completion_tokens <= 100000000)),
    cached_tokens             INTEGER CHECK (cached_tokens IS NULL OR (cached_tokens >= 0 AND cached_tokens <= 100000000)),
    total_tokens              INTEGER CHECK (total_tokens IS NULL OR (total_tokens >= 0 AND total_tokens <= 200000000)),
    price_in_snapshot         INTEGER,                      -- micro-USD / 1M tokens at request time
    price_cached_in_snapshot  INTEGER,
    price_out_snapshot        INTEGER,
    cost_micro_usd            INTEGER NOT NULL DEFAULT 0 CHECK (cost_micro_usd >= 0),
    latency_ms                INTEGER,
    ttft_ms                   INTEGER,                      -- NULL for non-stream
    usage_source              TEXT    NOT NULL DEFAULT 'missing' CHECK (usage_source IN ('upstream','missing')),
    error_code                TEXT,                         -- our error code or upstream error.code
    upstream_request_id       TEXT,
    created_at                INTEGER NOT NULL
);
CREATE INDEX ix_usage_ts           ON usage_log(ts DESC);
CREATE INDEX ix_usage_key_ts       ON usage_log(client_key_id, ts DESC);
CREATE INDEX ix_usage_alias_ts     ON usage_log(alias, ts DESC);
CREATE INDEX ix_usage_outcome_ts   ON usage_log(outcome, ts DESC);

-- ---------------------------------------------------------------------------
-- setting: mutable runtime settings editable from the dashboard
-- ---------------------------------------------------------------------------
CREATE TABLE setting (
    key        TEXT    PRIMARY KEY,
    value      TEXT    NOT NULL,
    updated_at INTEGER NOT NULL,
    updated_by INTEGER REFERENCES admin_user(id) ON DELETE SET NULL
) WITHOUT ROWID;

INSERT INTO setting (key, value, updated_at) VALUES
    ('site_name',           'llm-router',       0),
    ('warn_ratio_default',  '80',               0),
    ('usage_retention_days','90',               0),
    ('bootstrap_completed','0',                 0);

-- ---------------------------------------------------------------------------
-- Daily rollup used by the dashboard (5 min bucket granularity available from base table)
-- ---------------------------------------------------------------------------
CREATE VIEW v_usage_daily AS
SELECT date(ts / 1000, 'unixepoch')       AS day,
       client_key_id,
       alias,
       COUNT(*)                           AS requests,
       COALESCE(SUM(prompt_tokens), 0)    AS prompt_tokens,
       COALESCE(SUM(completion_tokens),0) AS completion_tokens,
       COALESCE(SUM(cached_tokens), 0)    AS cached_tokens,
       SUM(cost_micro_usd)                AS cost_micro_usd,
       SUM(CASE WHEN usage_source = 'missing' THEN 1 ELSE 0 END) AS requests_missing_usage,
       SUM(CASE WHEN outcome <> 'ok' THEN 1 ELSE 0 END)          AS requests_failed,
       CAST(AVG(latency_ms) AS INTEGER)   AS avg_latency_ms,
       CAST(AVG(ttft_ms) AS INTEGER)      AS avg_ttft_ms
FROM usage_log
GROUP BY day, client_key_id, alias;
