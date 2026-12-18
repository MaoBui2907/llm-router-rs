//! `/providers` — CRUD for upstream OpenAI-compatible endpoints, with the
//! upstream key encrypted at rest (`docs/spec.md §6.1`, `docs/schema.md §3`,
//! `docs/api.md §2`).
//!
//! Guarantees this module owns:
//!
//! * the plaintext key is used exactly once, to `crypto::seal` it with
//!   AAD `<provider.uid>|api_key`; only `api_key_last4` and a blake3 fingerprint
//!   remain readable;
//! * an empty key field on update keeps the stored ciphertext byte-identical
//!   (T2 AC-4) — and an empty key on create means **no key at all**
//!   (`auth_kind='none'`, the three key columns empty; T2.8, Ollama);
//! * a keyless provider is legal everywhere: no `Authorization` header is sent
//!   on the probe or by the proxy, and the UI says "không dùng key";
//! * the presets are **form defaults only**: they fill `base_url` / `auth_kind` /
//!   capability / model suggestions and create no row, and no proxy code ever
//!   branches on a preset name (T2.12, `docs/providers.md §1`);
//! * a provider declares the plane(s) it serves (`supports_llm` /
//!   `supports_decision`, `0005`). It is data, not a code path: the same card, the
//!   same pool, the same preset machinery — a decision-only provider is a badge,
//!   never a second kind of card (HYP-412);
//! * `base_url` validation lets `http://` through for loopback, RFC1918/ULA
//!   literals and `host.docker.internal` — Ollama's own default — without
//!   lowering the https requirement for public hosts (T2.13);
//! * archiving a provider that still has live aliases is a 400 with a message,
//!   not a foreign-key error (T2 AC-5);
//! * no page, fragment or error ever renders the key (T2 AC-3, AC-7).

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use serde::Deserialize;
use sqlx::FromRow;
use uuid::Uuid;

use crate::admin::provider_keys::{demote_to_none, promote_none_to_bearer, replace_pool};
use crate::admin::provider_quota::{self, QuotaAdapter, QuotaBlock, QuotaOutcome};
use crate::admin::view::{self, Base, Nav};
use crate::admin::{AdminError, AdminSession};
use crate::crypto;
use crate::state::{now_ms, AppState};

/// Timeout for the connectivity probe: a dashboard button must not hang for the
/// full upstream budget (600 s by default).
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Shown next to a successful probe of a *keyed* provider: `/models` is public on
/// OpenRouter and Command Code, so reachability is all this check proves.
pub const PUBLIC_MODELS_WARNING: &str =
    "provider trả /models công khai — key chỉ được kiểm khi gọi chat";

/// Headers the router owns or that would break the hop — never accepted as a
/// static provider header.
const FORBIDDEN_HEADERS: [&str; 12] = [
    "authorization",
    "host",
    "content-length",
    "content-type",
    "connection",
    "keep-alive",
    "transfer-encoding",
    "te",
    "upgrade",
    "cookie",
    "set-cookie",
    "accept-encoding",
];

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/providers", get(list).post(create))
        .route("/providers/new", get(new_form))
        .route("/providers/{id}", get(edit_form).post(update))
        .route("/providers/{id}/toggle", post(toggle))
        // HYP-405: the card dialog is server-rendered and swapped into a native
        // <dialog> by htmx, so the page URL never changes. A static segment, so it
        // cannot be swallowed by the `/providers/{id}` capture.
        .route("/providers/dialog", get(provider_dialog))
        // Lazy provisioning: the switch on a card whose preset has no row yet.
        .route("/providers/preset/{slug}/enable", post(enable_preset))
        .route("/providers/{id}/test", post(test_connectivity))
        // HYP-434: read-only quota fragment. A static-free sibling of
        // `/providers/{id}`, so it cannot be swallowed by that capture.
        .route("/providers/{id}/quota", get(quota_fragment))
        .route("/providers/{id}/models", get(model_suggestions))
        .route("/providers/{id}/archive", post(archive))
        // T8 — the upstream key pool (`docs/routing.md §11.1`).
        .route("/providers/{id}/keys", post(add_key))
        .route("/providers/{id}/keys/{key_id}/toggle", post(toggle_key))
        .route("/providers/{id}/keys/{key_id}/move", post(move_key))
        .route("/providers/{id}/keys/{key_id}/archive", post(archive_key))
        .route("/providers/{id}/keys/{key_id}/test", post(test_key))
        // HYP-429/T2 — dialog con "Models" (fragment htmx). Nhánh `/dialog` giữ
        // các route JSON của T1 (`/providers/{id}/active-models…`) nguyên vẹn:
        // cùng một module dữ liệu, hai bề mặt trả lời khác nhau.
        .route(
            "/providers/{id}/active-models/dialog",
            get(active_models_dialog).post(active_models_add),
        )
        .route(
            "/providers/{id}/active-models/dialog/{model_id}/toggle",
            post(active_models_toggle),
        )
        .route(
            "/providers/{id}/active-models/dialog/{model_id}/archive",
            post(active_models_archive),
        )
}

// ---------------------------------------------------------------------------
// Row + view model
// ---------------------------------------------------------------------------

/// One provider row, including the number of live aliases (for the "in use"
/// guard the list already displays).
#[derive(Debug, Clone, FromRow)]
pub struct ProviderRow {
    pub id: i64,
    pub uid: String,
    pub name: String,
    pub display_name: String,
    pub base_url: String,
    /// `'bearer'` (send `Authorization`) or `'none'` (Ollama, LM Studio, vLLM
    /// local). Kept as a discriminator instead of nullable columns because
    /// SQLite cannot drop `NOT NULL` inside sqlx's migration transaction —
    /// `migrations/0002_provider_auth_kind.sql` explains the whole trade-off.
    pub auth_kind: String,
    /// **Never** a credential: after `0003` the upstream key lives in
    /// `provider_key`, and `provider.api_key_*` is a trigger-guarded empty column
    /// (B2). There is deliberately no ciphertext field on this struct, so no
    /// query can put one here by accident (T8 AC-6).
    pub extra_headers_json: String,
    pub enabled: i64,
    pub created_at: i64,
    pub updated_at: i64,
    /// Live (non-archived) aliases pointing at this provider.
    pub live_aliases: i64,
    /// Live (enabled, non-archived) keys in this provider's pool. `0` for a
    /// keyless provider, and — after `0003` — the number the UI shows instead of a
    /// single masked key.
    pub live_keys: i64,
    /// Total pool size including disabled/archived rows, so "1 key, disabled"
    /// does not look like "no key".
    pub total_keys: i64,
    /// `'fill_first'` or `'round_robin'` (`docs/routing.md §4`). T8 stores and
    /// renders it; T10 is what actually rotates.
    pub key_strategy: String,
    /// Only meaningful for `round_robin`: how many consecutive uses one key may
    /// take before the pool moves on.
    pub key_sticky_limit: i64,
    /// `provider.preset_slug` (`0004`): the preset this row *is*, or `NULL` for a
    /// hand-written upstream. This — not `name` — is the identity of a preset
    /// card: after the `0004` merge the surviving row can be called anything
    /// (`openrouter-2`), and matching on the name would make its card vanish.
    pub preset_slug: Option<String>,
    /// `provider.supports_llm` (`0005`): the provider serves the LLM plane
    /// (`POST /v1/chat/completions`).
    pub supports_llm: i64,
    /// `provider.supports_decision` (`0005`): the provider serves the decision
    /// plane (`POST /v1/systemone`, stage 2). At least one of the two is always
    /// `1` — the column `CHECK` enforces it.
    pub supports_decision: i64,
}

/// The two planes a provider can serve, as a validated value.
///
/// The one error text for "a provider must serve something", shared by the form
/// validator and the parser so the message cannot drift.
const NEITHER_PLANE: &str =
    "Provider phải phục vụ ít nhất một mặt phẳng: bật LLM hoặc Decision (hoặc cả hai).";

fn flag_on(raw: &str) -> bool {
    matches!(raw.trim(), "1" | "on" | "true")
}

/// The strings are **the same** as `model_alias.plane` (`0005`) on purpose: the
/// "alias `llm` may only point at a provider with capability `llm`" rule then
/// stays one comparison instead of a second mapping table that can drift.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    pub llm: bool,
    pub decision: bool,
}

impl Capabilities {
    pub const LLM_ONLY: Self = Self {
        llm: true,
        decision: false,
    };
    pub const DECISION_ONLY: Self = Self {
        llm: false,
        decision: true,
    };
    pub const BOTH: Self = Self {
        llm: true,
        decision: true,
    };

    /// From the two stored columns. A row read back from the DB is already
    /// constrained by `0005`'s `CHECK`, so this cannot produce "neither".
    pub fn from_row(llm: i64, decision: i64) -> Self {
        Self {
            llm: llm == 1,
            decision: decision == 1,
        }
    }

    /// Parse what the provider form posts (`supports_llm` / `supports_decision`).
    ///
    /// Each box posts nothing when unticked and `1` when ticked — there is **no**
    /// hidden `0` twin next to it. A twin would send the same field twice and axum's
    /// `Form` answers `422 duplicate field`; that is exactly why
    /// `capabilities_posted` exists (`src/templates/providers/form.html`). Both off
    /// is refused here, because a provider that serves nothing can never be a valid
    /// alias target and `0005`'s `CHECK` would abort the write with a raw SQLite
    /// message instead of a form error.
    pub fn parse(raw_llm: &str, raw_decision: &str) -> Result<Self, String> {
        let parsed = Self {
            llm: flag_on(raw_llm),
            decision: flag_on(raw_decision),
        };
        if !parsed.llm && !parsed.decision {
            return Err(NEITHER_PLANE.to_string());
        }
        Ok(parsed)
    }

    /// [`Capabilities::parse`] guarded by the form's `capabilities_posted`
    /// marker. A body **without** the marker is a client that predates `0005`:
    /// it posts no capability, and it must not silently widen or narrow a live
    /// provider — `None` lets the caller keep what is stored (edit) or take the
    /// preset default (create). A body **with** the marker is a real answer, and
    /// "both unticked" is then a 400, not a fallback.
    pub fn parse_opt(
        posted: &str,
        raw_llm: &str,
        raw_decision: &str,
    ) -> Result<Option<Self>, String> {
        if !flag_on(posted) {
            return Ok(None);
        }
        Self::parse(raw_llm, raw_decision).map(Some)
    }

    pub fn supports(self, plane: &str) -> bool {
        match plane {
            "decision" => self.decision,
            _ => self.llm,
        }
    }

    /// Short Vietnamese label for the card, the dialog and the provider list.
    pub fn label(self) -> &'static str {
        match (self.llm, self.decision) {
            (true, true) => "LLM + Decision",
            (false, true) => "Decision",
            _ => "LLM",
        }
    }

    /// `llm`, `decision` or `llm+decision` — the machine-readable twin of
    /// [`Capabilities::label`], for `data-` attributes and tests.
    pub fn slug(self) -> &'static str {
        match (self.llm, self.decision) {
            (true, true) => "llm+decision",
            (false, true) => "decision",
            _ => "llm",
        }
    }
}

impl ProviderRow {
    /// Whether the provider authenticates with an upstream key at all (Ollama has
    /// none). Since `0003` a bearer provider's keys live in `provider_key`, so
    /// this is a *policy* question, not a "is a key stored" question.
    pub fn has_key(&self) -> bool {
        self.auth_kind == "bearer"
    }

    /// What the UI may show in the provider list: the pool size, because the
    /// individual last4 values belong to the key table on the detail page.
    pub fn masked_key(&self) -> String {
        if !self.has_key() {
            return "—".to_string();
        }
        if self.live_keys == 0 {
            // Only reachable through hand-written SQL (B1 keeps it impossible
            // through the UI): say so instead of pretending there is a key.
            return "không có key khả dụng".to_string();
        }
        match self.live_keys {
            1 => "1 key".to_string(),
            n => format!("{n} key"),
        }
    }

    /// The label next to the key column, so a keyless provider is not mistaken
    /// for one whose key failed to load.
    pub fn auth_label(&self) -> &'static str {
        if self.has_key() {
            "bearer"
        } else {
            "không dùng key"
        }
    }

    /// Header **names** of the encrypted static headers — values never leave the
    /// database in cleartext, not even for the owner.
    pub fn header_names(&self) -> String {
        let names = static_header_names(&self.extra_headers_json);
        if names.is_empty() {
            "—".to_string()
        } else {
            names.join(", ")
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled == 1
    }

    /// Which plane(s) this provider serves (`0005`).
    pub fn capabilities(&self) -> Capabilities {
        Capabilities::from_row(self.supports_llm, self.supports_decision)
    }

    pub fn updated_display(&self) -> String {
        crate::admin::view::format_ms(self.updated_at)
    }
}

fn provider_select(where_clause: &str) -> String {
    // The three `p.api_key_*` columns are not selected at all: after `0003` the
    // key lives in `provider_key` and those columns are trigger-guarded empty
    // (B2). `ProviderRow` therefore has no ciphertext field to populate (AC-6).
    format!(
        "SELECT p.id, p.uid, p.name, p.display_name, p.base_url, p.auth_kind, \
                p.extra_headers_json, p.enabled, p.created_at, p.updated_at, p.preset_slug, \
                p.supports_llm, p.supports_decision, \
                (SELECT COUNT(*) FROM model_alias a \
                  WHERE a.provider_id = p.id AND a.archived_at IS NULL) AS live_aliases, \
                (SELECT COUNT(*) FROM provider_key k \
                  WHERE k.provider_id = p.id AND k.enabled = 1 AND k.archived_at IS NULL) \
                    AS live_keys, \
                (SELECT COUNT(*) FROM provider_key k2 \
                  WHERE k2.provider_id = p.id AND k2.archived_at IS NULL) AS total_keys, \
                p.key_strategy, p.key_sticky_limit \
           FROM provider p WHERE {where_clause}"
    )
}

async fn load_provider(state: &AppState, id: i64) -> Result<ProviderRow, AdminError> {
    sqlx::query_as::<_, ProviderRow>(&provider_select("p.id = ?1 AND p.archived_at IS NULL"))
        .bind(id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| {
            AdminError::NotFound("Provider không tồn tại hoặc đã bị archive.".to_string())
        })
}

// ---------------------------------------------------------------------------
// Presets — form defaults only (`docs/providers.md §1`, T2.12)
// ---------------------------------------------------------------------------

/// A pre-filled provider form. **Not** a provider: choosing a preset writes no
/// row, and nothing outside this module ever reads a preset name — the proxy and
/// the router dispatch on `provider.auth_kind` alone, never on a preset id.
#[derive(Debug, Clone, Copy)]
pub struct Preset {
    pub slug: &'static str,
    pub display_name: &'static str,
    pub base_url: &'static str,
    pub auth_kind: &'static str,
    /// Placeholder in the "header phụ" box — attribution headers OpenRouter
    /// accepts, never a secret.
    pub extra_headers_hint: &'static str,
    /// Headers a row of this preset is **born** with, sealed like any header the
    /// admin types (`docs/providers.md §2b`). `{session}` inside a value is the
    /// proxy's per-request placeholder for an id that is stable across the turns
    /// of one conversation — so a gate that demands a session id (OpenCode Go:
    /// `x-opencode-session`) is data on the row, not a branch on a slug.
    pub default_headers: &'static [(&'static str, &'static str)],
    /// Suggested upstream model names. No prices: a stale pre-filled price
    /// silently under-charges quota (`docs/providers.md §4`).
    pub model_hints: &'static [&'static str],
    /// The catalogue endpoint when the upstream does **not** answer it at
    /// `{base_url}/models` (HYP-441: OpenCode Go serves chat at
    /// `/go/openai/v1` and its catalogue at `/go/v1/models`). `None` = the
    /// convention holds. Data, not a branch: resolved through [`row_models_url`].
    pub catalogue_url: Option<&'static str>,
    /// Which plane(s) this upstream serves (`0005`). A preset only supplies the
    /// **initial** value: the admin can change both toggles afterwards, and the
    /// router never branches on a preset slug — only on the stored columns.
    pub capabilities: Capabilities,
    pub note: &'static str,
}

/// Where a provider's model catalogue lives: `{base_url}/models`.
///
/// The **only** place that builds this URL. Every consumer goes through it — the
/// preset helper, the connectivity probe, the model-suggestion panel and the
/// per-key probe — so a `base_url` without its version prefix can be caught by one
/// assertion instead of four that each silently 404 (`HYP-412` D1: the Verathos
/// preset shipped as `https://api.verathos.ai`, and every one of these paths got a
/// 404 from a healthy upstream).
pub fn models_url(base_url: &str) -> String {
    format!("{}/models", base_url.trim_end_matches('/'))
}

impl Preset {
    /// The preset's own model catalogue endpoint. Every supported upstream answers
    /// `GET {base_url}/models`; Verathos publishes the decision models there too
    /// (**without** a key), which is what makes the model hints real instead of
    /// guessed (`https://verathos.ai/docs/api.md`).
    pub fn models_url(&self) -> String {
        match self.catalogue_url {
            Some(url) => url.to_string(),
            None => models_url(self.base_url),
        }
    }
}

/// Per-request placeholder in a static header value: replaced by the proxy with
/// an id that stays the same for every turn of one conversation.
pub(crate) const SESSION_PLACEHOLDER: &str = "{session}";

/// The headers a new row is created with: the admin's, plus the preset's own
/// when the admin left that name out (case-insensitive). Pure, so the merge is
/// asserted without a database; the caller seals the result.
fn with_preset_headers(
    preset: Option<&Preset>,
    mut headers: Vec<(String, String)>,
) -> Vec<(String, String)> {
    if let Some(preset) = preset {
        for (name, value) in preset.default_headers {
            if !headers
                .iter()
                .any(|(existing, _)| existing.eq_ignore_ascii_case(name))
            {
                headers.push(((*name).to_string(), (*value).to_string()));
            }
        }
    }
    headers
}

/// The catalogue URL of a **stored** row: its preset's, else `{base_url}/models`.
///
/// One helper for the three consumers (model panel, connectivity probe, per-key
/// probe), so a preset whose catalogue lives elsewhere cannot be partly fixed.
/// The preset's catalogue is used only when the row still points at the preset's
/// own `base_url`: a row renamed to a slug keeps its own connection, and the
/// preset URL is a fact about that upstream, not about the name.
pub fn row_models_url(row: &ProviderRow) -> String {
    let base = row.base_url.trim_end_matches('/');
    let catalogue = row_preset(row)
        .and_then(|slug| PRESETS.iter().find(|preset| preset.slug == slug))
        .filter(|preset| {
            preset
                .base_url
                .trim_end_matches('/')
                .eq_ignore_ascii_case(base)
        })
        .and_then(|preset| preset.catalogue_url);
    catalogue.map_or_else(|| models_url(&row.base_url), str::to_string)
}

/// The six presets, `deepseek` first because it is the default
/// (`docs/providers.md §2`). Order is the dropdown order.
pub const PRESETS: [Preset; 6] = [
    Preset {
        slug: "deepseek",
        display_name: "DeepSeek API",
        base_url: "https://api.deepseek.com/v1",
        auth_kind: "bearer",
        extra_headers_hint: "",
        default_headers: &[],
        model_hints: &["deepseek-flash", "deepseek-v4-pro"],
        catalogue_url: None,
        capabilities: Capabilities::LLM_ONLY,
        note: "Mặc định của router. Giá theo bảng peak/off-peak của DeepSeek — nhập giá peak.",
    },
    Preset {
        slug: "openrouter",
        display_name: "OpenRouter",
        base_url: "https://openrouter.ai/api/v1",
        auth_kind: "bearer",
        extra_headers_hint: "HTTP-Referer: https://your-site.example\nX-Title: llm-router",
        default_headers: &[],
        model_hints: &[],
        catalogue_url: None,
        // HYP-409: `/api/v1/systemone` is a real route on OpenRouter — measured
        // 08/12/2026: POST → 401 (behind the auth gate, same shape as
        // `/chat/completions`), a garbage path → 404, GET → 404 (POST only). So
        // the provider serves both planes and the form ticks both. What it does
        // **not** do is advertise a decision model: none of the 476 entries in
        // `GET /models` lists `/api/v1/systemone` in `endpoints`, so there is no
        // model hint to seed — the admin types the upstream model name by hand.
        capabilities: Capabilities::BOTH,
        note: "Lấy giá từ GET /api/v1/models: pricing.prompt × 1e12 = micro-USD/1M token. \
               System One (POST /api/v1/systemone) là route thật nhưng không model nào trong \
               /models khai báo ⇒ nhập tay tên model; giá plane decision cũng nhập tay.",
    },
    Preset {
        slug: "commandcode",
        display_name: "Command Code",
        base_url: "https://api.commandcode.ai/provider/v1",
        auth_kind: "bearer",
        extra_headers_hint: "",
        // Command Code's Provider API requires one stable session id per
        // conversation in `CommandCode-Session-Id` on `/chat/completions`,
        // `/responses` and `/messages` (docs: https://commandcode.ai/docs/provider
        // — enforced from 23/12/2026 00:00 UTC, `400 session_id_required`). Stored
        // as the shared `{session}` placeholder, like OpenCode Go's header, so
        // the proxy substitutes a per-conversation value without knowing a slug.
        default_headers: &[("CommandCode-Session-Id", SESSION_PLACEHOLDER)],
        model_hints: &[],
        catalogue_url: None,
        capabilities: Capabilities::LLM_ONLY,
        note: "Base URL phải có /provider/v1. Chỉ dùng model hỗ trợ /chat/completions (nhóm claude-* chỉ có /messages). Provider API yêu cầu session id theo hội thoại (CommandCode-Session-Id) — preset tự điền, giữ một giá trị cho mỗi hội thoại khi gửi nhiều lượt.",
    },
    Preset {
        slug: "ollama",
        display_name: "Ollama (local)",
        base_url: "http://localhost:11434/v1",
        auth_kind: "none",
        extra_headers_hint: "",
        default_headers: &[],
        model_hints: &[],
        catalogue_url: None,
        capabilities: Capabilities::LLM_ONLY,
        note: "Không cần key. Trong Docker dùng http://host.docker.internal:11434/v1 + extra_hosts host-gateway.",
    },
    Preset {
        slug: "verathos",
        display_name: "Verathos Decide",
        // `base_url` **carries** the version prefix, like every other preset here
        // (`deepseek` `/v1`, `openrouter` `/api/v1`, `commandcode` `/provider/v1`).
        // Nothing in this codebase injects `/v1`: `models_url()`, the connectivity
        // probe, the model-suggestion panel and the per-key probe all concatenate
        // straight onto `base_url`, and
        // stage 2 does the same with `/systemone` (HYP-413). Measured against the
        // live service: `/v1/models` → 200, `/models` → 404; `/v1/systemone` → 401
        // (exists), `/systemone` → 404. A bare host here makes a healthy provider
        // render "unreachable" and hands stage 2 an endpoint that does not exist.
        base_url: "https://api.verathos.ai/v1",
        auth_kind: "bearer",
        extra_headers_hint: "",
        default_headers: &[],
        // Từ `GET https://api.verathos.ai/v1/models` (endpoint **không** cần key).
        // Chỉ là gợi ý: giá và `max_state_tokens` vẫn phải nhập/copy tay.
        model_hints: &["d3-mini", "d3-flash", "kev-4b", "clef-flash"],
        catalogue_url: None,
        capabilities: Capabilities::DECISION_ONLY,
        note: "Chỉ phục vụ mặt phẳng Decision (System One, POST /v1/systemone) — không có /chat/completions. \
               Model + giá lấy từ GET /v1/models (không cần key).",
    },
    Preset {
        slug: "opencode-go",
        display_name: "OpenCode Go",
        // Chat is `.../go/openai/v1`; the catalogue is **not** under it
        // (`.../go/openai/v1/models` → 404), so `catalogue_url` carries the
        // real one. Only the `chat-completions` models of the catalogue are
        // callable from here; `responses` / `messages` / gemini / decision /
        // embeddings rows are dropped by `provider_models::supports_chat`.
        base_url: "https://opencode.ai/inference/go/openai/v1",
        auth_kind: "bearer",
        extra_headers_hint: "",
        // The Go chat plane rejects a request without a session id `400
        // MissingSessionID` **before** it looks at the key (measured 10/12/2026),
        // so the card is unusable for a plain OpenAI client without this header.
        // Value is the proxy's placeholder: a per-conversation id, not a constant.
        default_headers: &[("x-opencode-session", SESSION_PLACEHOLDER)],
        // No hard-coded names: the catalogue is public and changes often.
        model_hints: &[],
        catalogue_url: Some("https://opencode.ai/inference/go/v1/models"),
        capabilities: Capabilities::LLM_ONLY,
        note: "Catalogue riêng: GET https://opencode.ai/inference/go/v1/models (không cần key), \
               không phải base_url/models. Chỉ model khai báo `chat-completions` gọi được; model \
               free-tier của OpenCode trả 403 cho client ngoài. Quota gói Go đọc được bằng chính key Go \
               trong pool: dialog Quota của router gọi GET https://opencode.ai/inference/go/v1/usage \
               (adapter go-usage) và hiện 3 meter rolling/weekly/monthly.",
    },
];

/// Upstream model ids worth suggesting from a `GET /models` payload (T2.15).
///
/// Command Code publishes `supported_endpoints` per model and 12 of its models
/// (the `claude-*` group) only speak Anthropic's `/messages`, which this router
/// does not translate. Suggesting them would hand the admin an alias that always
/// fails, so a model is dropped only when it explicitly lists endpoints and
/// `/chat/completions` is not among them. Upstreams that publish no
/// `supported_endpoints` (OpenRouter, DeepSeek) keep every model.
pub fn suggestable_models(payload: &serde_json::Value) -> Vec<String> {
    let Some(data) = payload.get("data").and_then(|data| data.as_array()) else {
        return Vec::new();
    };
    data.iter()
        // Same gate as `provider_models::parse_models`, so the id list and the
        // model panel can never disagree about what is callable.
        .filter(|model| crate::admin::provider_models::supports_chat(model))
        .filter_map(|model| model.get("id").and_then(|id| id.as_str()))
        .map(str::to_string)
        .collect()
}

/// The slug of the "fill it in yourself" option in the preset dropdown. It is
/// **not** a preset: it renders a blank form.
pub const CUSTOM_PRESET: &str = "custom";

/// Preset of a provider **as stored**, for rows created or edited from now on
/// (`provider.preset_slug`, `migrations/0004_provider_preset_merge.sql`).
///
/// Must agree with the migration's backfill, which classifies by `name` **or**
/// `base_url`: before stage 1 the UI let an admin save two rows for one upstream
/// under different names (`openrouter`, `openrouter-2`), because
/// `ux_provider_name_live` only blocks identical names. Matching on `base_url` is
/// what makes "same connection = same provider" true. A blank/custom base_url
/// that matches no preset stays `None` — that is the hand-written upstream path
/// (`/providers/new`), which keeps `preset_slug` NULL.
pub fn preset_slug_for(base_url: &str, name: &str) -> Option<&'static str> {
    let wanted = name.trim().to_ascii_lowercase();
    if let Some(preset) = PRESETS.iter().find(|preset| preset.slug == wanted) {
        return Some(preset.slug);
    }

    // Same normalisation as `validate_base_url`: trim, drop trailing slashes.
    let normalised = base_url.trim().trim_end_matches('/').to_ascii_lowercase();
    PRESETS
        .iter()
        .find(|preset| {
            preset
                .base_url
                .trim_end_matches('/')
                .eq_ignore_ascii_case(&normalised)
        })
        .map(|preset| preset.slug)
}

/// Resolve a `?preset=`/form value. Unknown or absent ids fall back to the
/// default (DeepSeek) instead of erroring — a bookmarked form must still load.
pub fn preset_by_slug(slug: &str) -> &'static Preset {
    let wanted = slug.trim().to_ascii_lowercase();
    PRESETS
        .iter()
        .find(|preset| preset.slug == wanted)
        .unwrap_or(&PRESETS[0])
}

/// The preset a `?preset=` value asks for, or `None` for a **blank** form.
///
/// `custom` is the dropdown's escape hatch (`src/templates/providers/form.html`):
/// it must not pre-fill anything, so it is not a preset and must not silently
/// become DeepSeek. An unknown or absent id still falls back to the default.
pub fn preset_for_slug(slug: &str) -> Option<&'static Preset> {
    if slug.trim().eq_ignore_ascii_case(CUSTOM_PRESET) {
        None
    } else {
        Some(preset_by_slug(slug))
    }
}

// ---------------------------------------------------------------------------
// Validation (pure, unit-tested)
// ---------------------------------------------------------------------------

/// The values a provider form can hold, after validation and normalisation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderInput {
    pub name: String,
    pub display_name: String,
    pub base_url: String,
    /// `None` (or empty) means "no upstream key" — legal for Ollama.
    pub api_key: Option<String>,
    pub headers: Vec<(String, String)>,
    pub key_strategy: String,
    pub key_sticky_limit: i64,
    /// Which plane(s) the provider serves (`0005`). At least one is always on.
    pub capabilities: Capabilities,
}

/// Lowercase slug used as `provider.name` and `owned_by` in `/v1/models`.
pub fn validate_slug(raw: &str) -> Result<String, String> {
    let slug = raw.trim().to_ascii_lowercase();
    if slug.is_empty() {
        return Err("Tên (slug) không được để trống.".to_string());
    }
    if slug.len() > 40 {
        return Err("Tên (slug) tối đa 40 ký tự.".to_string());
    }
    if !slug
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err(
            "Tên (slug) chỉ dùng chữ thường a-z, số 0-9, '-' và '_' (dùng cho owned_by trong /v1/models)."
                .to_string(),
        );
    }
    if !slug
        .chars()
        .next()
        .map(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .unwrap_or(false)
    {
        return Err("Tên (slug) phải bắt đầu bằng chữ thường hoặc số.".to_string());
    }
    Ok(slug)
}

/// Normalise `base_url`: absolute http(s), no query/fragment, no trailing slash.
///
/// `https` is required for public hosts. Plain `http` is allowed **without** any
/// env switch only for addresses that cannot leave the machine or the local
/// network — Ollama's own default is `http://localhost:11434/v1`, and forcing
/// `ROUTER_ALLOW_INSECURE_UPSTREAM=1` on for it would also open plain http to
/// every public host (`docs/providers.md §3.1`):
///
/// * loopback literals `127.0.0.0/8`, `::1`;
/// * RFC1918 `10/8`, `172.16/12`, `192.168/16`, CGNAT `100.64/10`, link-local
///   `169.254/16` + `fe80::/10`, IPv6 ULA `fc00::/7`;
/// * the conventional names `localhost`, `*.localhost`,
///   `host.docker.internal`.
///
/// Everything else over `http` is refused unless the switch is on. No DNS
/// resolution happens here: a *name* that merely resolves to a private address
/// (`10.0.0.5.example.com`) stays refused, so validation cannot be used as a
/// DNS-rebinding oracle.
pub fn validate_base_url(raw: &str, allow_insecure: bool) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Base URL không được để trống.".to_string());
    }
    let url = reqwest::Url::parse(trimmed).map_err(|_| {
        "Base URL không phải URL hợp lệ (ví dụ: https://api.deepseek.com/v1).".to_string()
    })?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(
            "Base URL phải dùng http:// hoặc https:// (upstream OpenAI-compatible).".to_string(),
        );
    }
    if url.host_str().unwrap_or_default().is_empty() {
        return Err("Base URL thiếu host.".to_string());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("Base URL không được chứa query string hoặc fragment.".to_string());
    }
    if url.scheme() == "http" && !allow_insecure && !is_local_upstream_host(&url) {
        return Err(format!(
            "Base URL http:// tới host công khai '{host}' bị từ chối: key upstream sẽ đi trên kết nối \
             không mã hoá. Dùng https://, hoặc bật ROUTER_ALLOW_INSECURE_UPSTREAM=1 nếu đây là \
             upstream công khai nội bộ mà bạn chấp nhận. http:// tới loopback, IP private literal \
             (10/8, 172.16/12, 192.168/16) và host.docker.internal thì luôn được phép.",
            host = url.host_str().unwrap_or_default()
        ));
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

/// Whether an `http://` `base_url` stays inside the machine / local network.
///
/// Deliberately literal-only: no DNS lookup, so a public name that resolves to a
/// private address is still refused.
pub fn is_local_upstream_host(url: &reqwest::Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host
        .trim_matches(|c| c == '[' || c == ']')
        .to_ascii_lowercase();
    // Two *convention* names, handled differently on purpose
    // (`docs/providers.md` §4.2):
    //
    // * `*.localhost` — RFC 6761 §6.3 makes `.localhost` special-use: a
    //   standards-compliant resolver always answers loopback for the whole zone
    //   and the zone cannot be delegated from public DNS, so `api.localhost` is
    //   as safe as `localhost`. Residual risk, stated in the doc: a resolver
    //   that ignores RFC 6761 could hand back a real IP.
    // * `host.docker.internal` — exactly that name, no suffix. It is a Docker
    //   convention with no such protection, so `host.docker.internal.evil.test`
    //   must stay refused.
    //
    // No other suffix is ever accepted: the allowlist is `localhost` + this one
    // exact name, and validation still never resolves DNS.
    if host == "localhost" || host.ends_with(".localhost") || host == "host.docker.internal" {
        return true;
    }
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                // CGNAT 100.64.0.0/10 (what some tailnets hand out).
                || (v4.octets()[0] == 100 && (64..128).contains(&v4.octets()[1]))
        }
        Ok(std::net::IpAddr::V6(v6)) => {
            let first = v6.segments()[0];
            v6.is_loopback()
                || v6.is_unspecified()
                // Unique local fc00::/7.
                || (first & 0xfe00) == 0xfc00
                // Link-local fe80::/10.
                || (first & 0xffc0) == 0xfe80
                // IPv4-mapped 127.0.0.0/8 and 10/8 etc.
                || v6.to_ipv4_mapped().is_some_and(|v4| {
                    v4.is_loopback() || v4.is_private() || v4.is_link_local()
                })
        }
        Err(_) => false,
    }
}

fn has_control_chars(value: &str) -> bool {
    value.chars().any(|c| c.is_control() && c != '\t')
}

/// Parse the `Name: value` header textarea. Blank lines and `#` comments are
/// ignored; duplicates (case-insensitive) and router-owned headers are refused.
pub fn parse_extra_headers(raw: &str) -> Result<Vec<(String, String)>, String> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (index, line) in raw.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(format!(
                "Dòng {} của header phụ không đúng dạng 'Tên-Header: giá trị'.",
                index + 1
            ));
        };
        let name = name.trim();
        let value = value.trim();
        if name.is_empty() || value.is_empty() {
            return Err(format!(
                "Dòng {} của header phụ thiếu tên hoặc giá trị.",
                index + 1
            ));
        }
        if name.len() > 64
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(format!(
                "Tên header phụ ở dòng {} không hợp lệ (chỉ a-z, A-Z, 0-9, '-', '_').",
                index + 1
            ));
        }
        let lower = name.to_ascii_lowercase();
        if FORBIDDEN_HEADERS.contains(&lower.as_str()) {
            return Err(format!(
                "Header '{name}' do router quản lý — không đặt được trong header phụ."
            ));
        }
        if has_control_chars(value) {
            return Err(format!("Giá trị header '{name}' chứa ký tự điều khiển."));
        }
        if out
            .iter()
            .any(|(existing, _)| existing.eq_ignore_ascii_case(name))
        {
            return Err(format!("Header '{name}' bị khai báo hai lần."));
        }
        out.push((name.to_string(), value.to_string()));
    }
    Ok(out)
}

/// Validate a submitted provider form.
pub fn validate_provider(
    raw: &ProviderForm,
    allow_insecure: bool,
    capabilities: Capabilities,
) -> Result<ProviderInput, String> {
    let name = validate_slug(&raw.name)?;
    let display_name = raw.display_name.trim().to_string();
    if display_name.is_empty() {
        return Err("Tên hiển thị không được để trống.".to_string());
    }
    if display_name.chars().count() > 80 {
        return Err("Tên hiển thị tối đa 80 ký tự.".to_string());
    }
    let base_url = validate_base_url(&raw.base_url, allow_insecure)?;
    let key = raw.api_key.trim();
    if has_control_chars(key) {
        return Err("Key upstream chứa ký tự điều khiển (xuống dòng?) — kiểm tra lại.".to_string());
    }
    let headers = parse_extra_headers(&raw.extra_headers)?;
    let key_strategy = validate_key_strategy(&raw.key_strategy)?;
    let key_sticky_limit = validate_sticky_limit(&raw.key_sticky_limit)?;
    // `capabilities` is the caller's fallback (the preset on create, the stored
    // row on edit) for a body that predates `0005`; a body that carries the
    // marker is a real answer, where "both unticked" is refused, not defaulted.
    let capabilities = Capabilities::parse_opt(
        &raw.capabilities_posted,
        &raw.supports_llm,
        &raw.supports_decision,
    )?
    .unwrap_or(capabilities);
    Ok(ProviderInput {
        name,
        display_name,
        base_url,
        api_key: (!key.is_empty()).then(|| key.to_string()),
        headers,
        key_strategy,
        key_sticky_limit,
        capabilities,
    })
}

/// `fill_first` (default) or `round_robin`, and nothing else.
///
/// The column carries the same `CHECK`; validating here is what turns a bad radio
/// value into a 400 with a message instead of a raw trigger abort.
pub fn validate_key_strategy(raw: &str) -> Result<String, String> {
    match raw.trim() {
        "" | "fill_first" => Ok("fill_first".to_string()),
        "round_robin" => Ok("round_robin".to_string()),
        other => Err(format!(
            "Strategy chọn key không hợp lệ ('{other}') — chỉ có fill_first hoặc round_robin."
        )),
    }
}

/// `provider.key_sticky_limit`: 1..=100, default 3 (`docs/routing.md §4`).
pub fn validate_sticky_limit(raw: &str) -> Result<i64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(3);
    }
    let value: i64 = trimmed
        .parse()
        .map_err(|_| "Sticky limit phải là số nguyên từ 1 đến 100.".to_string())?;
    if !(1..=100).contains(&value) {
        return Err(format!(
            "Sticky limit phải trong khoảng 1..100 (đang là {value})."
        ));
    }
    Ok(value)
}

fn static_header_names(json: &str) -> Vec<String> {
    serde_json::from_str::<BTreeMap<String, String>>(json)
        .map(|map| map.into_keys().collect())
        .unwrap_or_default()
}

fn seal_headers(
    state: &AppState,
    provider_uid: &str,
    headers: &[(String, String)],
) -> Result<String, AdminError> {
    let mut sealed = BTreeMap::new();
    for (name, value) in headers {
        let bound = crypto::aad_header(provider_uid, name);
        let cipher = crypto::seal(&state.master_key, &bound, value.as_bytes())
            .map_err(|e| AdminError::Internal(format!("cannot seal header {name}: {e}")))?;
        sealed.insert(name.clone(), cipher);
    }
    serde_json::to_string(&sealed)
        .map_err(|e| AdminError::Internal(format!("cannot serialise extra headers: {e}")))
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "providers/form.html")]
struct FormTemplate {
    base: Base,
    is_new: bool,
    provider_id: i64,
    /// Selected preset and the whole list, for the "điền sẵn" dropdown.
    presets: &'static [Preset],
    selected_preset: String,
    preset_note: String,
    model_hints: String,
    headers_hint: String,
    auth_kind: String,
    /// Capability checkboxes (`0005`), echoed back on a validation error so a
    /// typo elsewhere in the form does not silently reset them.
    supports_llm: bool,
    supports_decision: bool,
    name: String,
    display_name: String,
    base_url: String,
    /// Where the model panel's catalogue actually lives — a preset may serve
    /// chat under one path and models under another (`row_models_url`).
    catalogue_url: String,
    /// Short description of the pool (count + strategy) — the keys themselves are
    /// never rendered on this page, not even their last4 (that is the key table's
    /// job, so grep "last4" in one template only).
    key_hint: String,
    extra_header_names: String,
    /// The textarea contents. On a successful GET this is empty: the form only
    /// accepts a *replacement* set, and the stored values are never rendered
    /// back (they are ciphertext, and their cleartext is not meant to be
    /// re-readable). On a validation error it echoes what the admin just typed,
    /// so a typo in one line does not wipe the others.
    extra_headers_text: String,
    error: String,
    live_aliases: i64,
    /// `true` when the provider has an upstream key at all, so the "xoá key"
    /// checkbox is only shown when there is something to remove.
    has_pool: bool,
    /// The key pool, rendered below the form on the edit page
    /// (`providers/keys.html` is included, not embedded as a nested template, so
    /// the card always shares this page's `base`/CSRF context).
    key_pool: Vec<KeyRow>,
    keyless: bool,
    key_error: String,
    key_notice: String,
    /// Pool strategy radio (`docs/routing.md §4`, §11.1). Stored on the provider,
    /// so the key card can post it without a second form.
    key_strategy: String,
    key_sticky_limit: i64,
}

/// Load the key card's data (`docs/routing.md §11.1`).
///
/// Pre-computes every string the template prints, so the template never calls a
/// method on a row that also carries a fingerprint, and `last4` is the only piece
/// of the credential that ever reaches the markup.
async fn load_key_rows(state: &AppState, provider_id: i64) -> Result<Vec<KeyRow>, AdminError> {
    let keys = crate::admin::provider_keys::list_keys(state, provider_id, false).await?;
    let now = now_ms();
    let total = keys.len();
    Ok(keys
        .into_iter()
        .enumerate()
        .map(|(index, row)| KeyRow {
            legacy: row.is_legacy_aad(),
            first: index == 0,
            last: index + 1 == total,
            status: row.status_text(now),
            last_used: row.last_used_display(),
            last_error: row
                .last_error_code
                .clone()
                .unwrap_or_else(|| "—".to_string()),
            row,
        })
        .collect())
}

/// One rendered key. Pre-computes everything the template prints so askama never
/// needs a method call on a row that also holds a fingerprint.
struct KeyRow {
    row: crate::admin::provider_keys::ProviderKey,
    legacy: bool,
    first: bool,
    last: bool,
    status: String,
    last_used: String,
    last_error: String,
}

/// Fields every provider page passes to `FormTemplate`, preset included.
struct FormSeed {
    presets: &'static [Preset],
    selected_preset: String,
    preset_note: String,
    model_hints: String,
    headers_hint: String,
    auth_kind: String,
    capabilities: Capabilities,
}

impl FormSeed {
    fn from_preset(preset: &'static Preset, note: Option<String>) -> Self {
        Self {
            presets: &PRESETS,
            selected_preset: preset.slug.to_string(),
            preset_note: note.unwrap_or_else(|| preset.note.to_string()),
            model_hints: preset.model_hints.join(", "),
            headers_hint: preset.extra_headers_hint.to_string(),
            auth_kind: preset.auth_kind.to_string(),
            capabilities: preset.capabilities,
        }
    }

    /// Seed for a **blank** form: the "Khác (tự điền)" option. Nothing is
    /// pre-filled and no preset note or model hint is shown.
    fn blank() -> Self {
        Self {
            presets: &PRESETS,
            selected_preset: CUSTOM_PRESET.to_string(),
            preset_note: String::new(),
            model_hints: String::new(),
            headers_hint: String::new(),
            auth_kind: "bearer".to_string(),
            // A hand-written upstream is assumed to speak the plane the router
            // actually serves today; the admin can tick Decision as well.
            capabilities: Capabilities::LLM_ONLY,
        }
    }

    /// Seed for an existing provider: no preset is selected, because the row is
    /// the source of truth and the select must not claim it came from one.
    fn for_existing(row: &ProviderRow) -> Self {
        Self {
            presets: &PRESETS,
            selected_preset: "custom".to_string(),
            preset_note: String::new(),
            model_hints: String::new(),
            headers_hint: String::new(),
            auth_kind: row.auth_kind.clone(),
            capabilities: row.capabilities(),
        }
    }
}

impl FormTemplate {
    /// A blank "Thêm provider" page. No key pool exists yet, so the card is empty.
    fn new_page(base: Base, seed: FormSeed) -> Self {
        Self {
            base,
            is_new: true,
            provider_id: 0,
            presets: seed.presets,
            selected_preset: seed.selected_preset,
            preset_note: seed.preset_note,
            model_hints: seed.model_hints,
            headers_hint: seed.headers_hint,
            auth_kind: seed.auth_kind,
            supports_llm: seed.capabilities.llm,
            supports_decision: seed.capabilities.decision,
            name: String::new(),
            display_name: String::new(),
            base_url: String::new(),
            catalogue_url: String::new(),
            key_hint: String::new(),
            extra_header_names: String::new(),
            extra_headers_text: String::new(),
            error: String::new(),
            live_aliases: 0,
            has_pool: false,
            key_pool: Vec::new(),
            keyless: false,
            key_error: String::new(),
            key_notice: String::new(),
            key_strategy: "fill_first".to_string(),
            key_sticky_limit: 3,
            // The detail page's key card never reopens a dialog.
        }
    }
}

// ---------------------------------------------------------------------------
// Forms
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
pub struct ProviderForm {
    #[serde(rename = "_csrf", default)]
    pub csrf: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub extra_headers: String,
    /// Checkbox "xoá key" on the edit form: turn a keyed provider keyless.
    #[serde(default)]
    pub remove_key: String,
    /// `fill_first` | `round_robin` — the pool strategy radio (`docs/routing.md §4`).
    /// Absent on a hand-written POST means the default, so the form is still
    /// usable without JavaScript.
    #[serde(default)]
    pub key_strategy: String,
    /// Consecutive uses one key may take (`round_robin` only), 1..=100.
    #[serde(default)]
    pub key_sticky_limit: String,
    /// Set by the form (`capabilities_posted=1`) so an unticked pair can be told
    /// apart from a client that predates `0005` and posts nothing. Without it,
    /// "admin unticked both" and "old client" are the same empty body: the first
    /// must be a 400, the second must not silently change a live provider.
    #[serde(default)]
    pub capabilities_posted: String,
    /// `1` when the "LLM" capability checkbox is ticked; empty when unticked.
    #[serde(default)]
    pub supports_llm: String,
    /// `1` when the "Decision" capability checkbox is ticked; empty when unticked.
    #[serde(default)]
    pub supports_decision: String,
    /// Which preset the admin picked. Only used to re-render the form — it is
    /// never stored and never affects the created row (T2.12).
    #[serde(default)]
    pub preset: String,
    /// Which form posted. `key_strategy` is the key card's strategy form, whose
    /// answer is the key card fragment (`providers/keys.html`) instead of a page
    /// navigation; any other value is the full provider form.
    #[serde(default)]
    pub intent: String,
}

impl ProviderForm {
    /// Whether the "xoá key" checkbox was ticked. Browsers send `on` for a
    /// checked box and omit it entirely when unchecked, but a hand-written POST
    /// may send any value, so treat only explicit falsy strings as "no".
    pub fn remove_key_flag(&self) -> bool {
        !matches!(
            self.remove_key.trim().to_ascii_lowercase().as_str(),
            "" | "0" | "off" | "false"
        )
    }
}

/// The `_csrf`-only body shared by toggle / archive / key test.
///
/// Stage 3 dropped the `back` field: a dialog action no longer redirects to
/// `?open=<slug>`, it swaps the key card (or the grid) in place, so there is no
/// destination to remember. Unknown fields are ignored by serde, so the old
/// markup keeps working.
#[derive(Debug, Deserialize)]
struct IdForm {
    #[serde(rename = "_csrf", default)]
    csrf: String,
}

/// `POST /providers/preset/{slug}/enable` — the switch on an unconfigured card.
#[derive(Debug, Default, Deserialize)]
struct EnablePresetForm {
    #[serde(rename = "_csrf", default)]
    csrf: String,
    /// Optional first key of the pool (Ollama needs none).
    #[serde(default)]
    api_key: String,
    #[serde(default)]
    label: String,
}

// ---------------------------------------------------------------------------
// GET /providers
// ---------------------------------------------------------------------------

/// `GET /providers` — a **fixed grid of the presets** (HYP-405), not a grid of
/// `provider` rows.
///
/// This is the data-model fix, not a restyle: a provider is a connection tier and
/// a provider may own many keys, so two OpenRouter keys must collapse into **one**
/// card. The card set therefore comes from [`PRESETS`]; a row only ever supplies
/// the state of a card (configured / off / on) and its key-pool size.
///
/// Rows that match **no** preset — an upstream the admin typed by hand at
/// `/providers/new` — keep their own card at the end, because hiding a live
/// provider would hide live traffic. A legacy duplicate (several live rows for one
/// preset, which naively created N cards) renders as a single card here; merging
/// those rows is `HYP-406` and deliberately not done by this page.
async fn list(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AdminError> {
    let rows =
        sqlx::query_as::<_, ProviderRow>(&provider_select("p.archived_at IS NULL ORDER BY p.name"))
            .fetch_all(&state.pool)
            .await?;

    let base = Base::load(&state, &session, Nav::Providers, view::flash_from(&query)).await;
    let cards = provider_cards(&rows);
    Ok(Html(
        ListTemplate {
            base,
            cards,
            preset_count: PRESETS.len(),
            flash_level: String::new(),
            flash_text: String::new(),
        }
        .render()?,
    )
    .into_response())
}

// ---------------------------------------------------------------------------
// HYP-405 — fixed preset grid + in-place dialog
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "providers/list.html")]
struct ListTemplate {
    base: Base,
    cards: Vec<ProviderCard>,
    /// Number of presets in the fixed grid — the summary line states it, so a
    /// card that goes missing is visible instead of silently absent.
    preset_count: usize,
    /// `providers/grid.html` is `{% include %}`d here and is also the swapped
    /// fragment of every card action, so the page renderer carries the fragment's
    /// flash fields too — empty, because the page flash lives in `base.flash`.
    flash_level: String,
    flash_text: String,
}

/// The grid fragment (`providers/grid.html`), rendered on its own by every card
/// action: toggle, archive, enable.
///
/// Stage 3 turned those three writes from `302 → full page reload` into `200 →
/// swap this fragment over `#providers-grid``. One request, no scroll jump, no
/// lost focus, and the state the operator sees is the state the database holds
/// (the fragment is re-read from SQL after the write, never patched in JS).
#[derive(Template)]
#[template(path = "providers/grid.html")]
struct GridTemplate {
    base: Base,
    cards: Vec<ProviderCard>,
    preset_count: usize,
    /// The copy for this answer, rendered inside the fragment as well as sent as
    /// `HX-Trigger`: the swapped markup must explain itself on its own (and the
    /// tests can read it), never depend on a toast that may not be on screen.
    flash_level: String,
    flash_text: String,
}

impl GridTemplate {
    /// Re-read the grid from SQL after a write, so the answer can never disagree
    /// with the stored row.
    async fn load(state: &AppState, session: &AdminSession) -> Result<Self, AdminError> {
        let rows = sqlx::query_as::<_, ProviderRow>(&provider_select(
            "p.archived_at IS NULL ORDER BY p.name",
        ))
        .fetch_all(&state.pool)
        .await?;
        let base = Base::load(state, session, Nav::Providers, view::Flash::NONE).await;
        Ok(Self {
            base,
            cards: provider_cards(&rows),
            preset_count: PRESETS.len(),
            flash_level: String::new(),
            flash_text: String::new(),
        })
    }

    fn answer(mut self, level: &str, message: &str) -> Result<Response, AdminError> {
        self.flash_level = level.to_string();
        self.flash_text = message.to_string();
        Ok(htmx_fragment(self.render()?))
    }
}

/// One htmx answer: just the fragment body.
///
/// Always `200`: htmx does not swap a non-2xx response by default, so an error
/// that came back as `400` would leave the operator staring at stale markup with
/// no message anywhere. Errors therefore travel as copy inside the swapped
/// fragment (the grid's inline alert, the key card's `key_error`), never as a
/// status code the swap silently drops. The fragment carries its own message, so
/// it does **not** also fire `HX-Trigger`: the operator must see the reason once,
/// next to the thing it is about — not as a second, contextless toast.
fn htmx_fragment(html: String) -> Response {
    Html(html).into_response()
}

/// The key pool card on its own (`providers/keys.html`), which is also the swap
/// target of every key action (`hx-target="closest .card"`).
///
/// The same markup is `{% include %}`d by the card dialog and by the full provider
/// page, so a key added inside the dialog and one added on the page cannot render
/// differently.
///
/// HYP-462: the card carries no count and no connection field. Its strategy form
/// posts the strategy alone, so this context needs none of the provider fields.
#[derive(Template)]
#[template(path = "providers/keys.html")]
struct KeysTemplate {
    base: Base,
    provider_id: i64,
    key_pool: Vec<KeyRow>,
    keyless: bool,
    key_error: String,
    key_notice: String,
    key_strategy: String,
    key_sticky_limit: i64,
}

impl KeysTemplate {
    /// Re-read the pool from SQL and rebuild the card. `error`/`notice` are the
    /// copy for this answer; both are our own strings, never the upstream body.
    async fn load(
        state: &AppState,
        session: &AdminSession,
        row: &ProviderRow,
        error: String,
        notice: String,
    ) -> Result<Self, AdminError> {
        let base = Base::load(state, session, Nav::Providers, view::Flash::NONE).await;
        Ok(Self {
            base,
            provider_id: row.id,
            key_pool: load_key_rows(state, row.id).await?,
            keyless: row.auth_kind == "none",
            key_error: error,
            key_notice: notice,
            key_strategy: row.key_strategy.clone(),
            key_sticky_limit: row.key_sticky_limit,
        })
    }

    async fn answer(
        state: &AppState,
        session: &AdminSession,
        row: &ProviderRow,
        error: String,
        notice: String,
    ) -> Result<Response, AdminError> {
        let template = Self::load(state, session, row, error, notice).await?;
        Ok(htmx_fragment(template.render()?))
    }
}

/// One card of `/providers` (HYP-405).
///
/// The card set is derived from [`PRESETS`], so a card is **not** a `provider`
/// row: `provider_id` is `None` for a preset nobody has configured yet. A preset
/// with a row supplies the state and the pool size; the preset supplies the name
/// and the default `base_url`.
#[derive(Debug, Clone)]
pub struct ProviderCard {
    pub slug: String,
    pub display_name: String,
    pub auth_label: &'static str,
    /// Which plane(s) this provider serves (`0005`). For a configured card it is
    /// read from the row; for a preset nobody has configured it is the preset's
    /// declared capability, so the grid never claims a decision provider wants a
    /// chat alias. Exactly one card per preset, whether it serves one plane or
    /// both — the capability is a badge, not a second card.
    pub capabilities: Capabilities,
    /// A live `provider` row exists for this card.
    pub configured: bool,
    pub enabled: bool,
    pub provider_id: Option<i64>,
    /// `COUNT(provider_key WHERE archived_at IS NULL)` across the card's rows —
    /// the number the user checks ("2 key OpenRouter ⇒ 1 card, 2 key").
    pub key_count: i64,
    pub live_aliases: i64,
    pub header_names: String,
    pub note: String,
    pub updated_display: String,
    /// GET that renders this card's dialog fragment (`providers/dialog.html`).
    pub dialog_url: String,
    /// HYP-434: GET that renders this provider's quota fragment
    /// (`providers/quota.html`). Empty for a card that has no row yet — there is
    /// no credential to read quota with before the provider exists.
    pub quota_url: String,
    /// The no-JavaScript destination of the whole-card link.
    pub fallback_url: String,
    /// What the switch posts: the row toggle for a configured preset, the
    /// lazy-create route for one that has no row yet.
    pub toggle_action: String,
}

impl ProviderCard {
    /// Pool size in words. A keyless upstream says so; a pool with zero keys says
    /// that too, so "empty pool" and "no key needed" never read the same.
    pub fn key_summary(&self) -> String {
        if self.auth_label == "không dùng key" {
            return "—".to_string();
        }
        match self.key_count {
            0 => "chưa có key".to_string(),
            1 => "1 key".to_string(),
            n => format!("{n} key"),
        }
    }

    /// Vietnamese capability label for the card and the dialog
    /// ("LLM", "Decision", "LLM + Decision").
    pub fn capability_label(&self) -> &'static str {
        self.capabilities.label()
    }

    /// Machine-readable twin of [`ProviderCard::capability_label`], rendered as a
    /// `data-capability` attribute so a test can assert the card's plane without
    /// parsing prose.
    pub fn capability_slug(&self) -> &'static str {
        self.capabilities.slug()
    }

    pub fn state_label(&self) -> &'static str {
        match (self.configured, self.enabled) {
            (false, _) => "chưa cấu hình",
            (true, true) => "bật",
            (true, false) => "tắt",
        }
    }

    /// Card modifier. A configured-but-off card keeps the exact
    /// `provider-card is-off` pair the previous grid used; an unconfigured preset
    /// gets its own state instead of pretending to be off (it has no row at all).
    pub fn state_class(&self) -> &'static str {
        match (self.configured, self.enabled) {
            (false, _) => " is-unconfigured",
            (true, true) => "",
            (true, false) => " is-off",
        }
    }

    pub fn badge_class(&self) -> &'static str {
        match (self.configured, self.enabled) {
            (false, _) => "badge text-bg-secondary",
            (true, true) => "badge text-bg-success",
            (true, false) => "badge text-bg-secondary",
        }
    }

    /// A card can only be probed once it owns a row — there is nothing to probe
    /// before that, so its Test button is not rendered at all.
    pub fn has_probe(&self) -> bool {
        self.provider_id.is_some()
    }

    /// The row id behind `#probe-{id}` and `/providers/{id}/test`. `0` is only
    /// ever reached for a card [`ProviderCard::has_probe`] already excluded.
    pub fn probe_id(&self) -> i64 {
        self.provider_id.unwrap_or(0)
    }

    /// Whether this card has somewhere to read quota from (HYP-434).
    pub fn has_quota(&self) -> bool {
        !self.quota_url.is_empty()
    }
}

/// Row ↔ preset identification (HYP-405 scope §2): a preset owns the `provider`
/// rows whose `name` equals [`Preset::slug`], which is also the name
/// `POST /providers` writes when the admin accepts the preset default.
///
/// Deliberately **name only**: a legacy row typed by hand (`openrouter-2`) is not
/// silently absorbed into the OpenRouter card here — merging duplicate rows is
/// `HYP-406` (migration + re-seal), and this page must not pretend it happened.
pub fn preset_slug_of_name(name: &str) -> Option<&'static str> {
    let wanted = name.trim().to_ascii_lowercase();
    PRESETS
        .iter()
        .find(|preset| preset.slug == wanted)
        .map(|preset| preset.slug)
}

/// Which preset a **stored row** represents.
///
/// `preset_slug` is authoritative — it is written by
/// [`preset_slug_for`] on every create/update and by the `0004` backfill, and it
/// matches on `base_url`, not on the name. The name check stays as a fallback for
/// a row written by a binary from before `0004` whose column is still `NULL`
/// (that binary is the one that allowed `openrouter-2` to exist).
pub fn row_preset(row: &ProviderRow) -> Option<&str> {
    match row.preset_slug.as_deref() {
        Some(slug) => PRESETS
            .iter()
            .find(|preset| preset.slug == slug)
            .map(|preset| preset.slug),
        None => preset_slug_of_name(&row.name),
    }
}

/// The live row that represents a preset, if any.
///
/// `ux_provider_preset_live` (`0004`) allows at most one live row per preset, so
/// this is that row or `None`; the sort only makes the choice deterministic.
pub fn preset_row<'a>(rows: &'a [ProviderRow], slug: &str) -> Option<&'a ProviderRow> {
    rows.iter()
        .filter(|row| row_preset(row) == Some(slug))
        .min_by_key(|row| row.id)
}

/// Build the fixed grid: one card per preset (in `PRESETS` order), then one card
/// per **non-preset** live row so a hand-written upstream is never hidden.
pub fn build_cards(rows: &[ProviderRow]) -> Vec<ProviderCard> {
    let mut cards = Vec::with_capacity(PRESETS.len() + rows.len());

    for preset in PRESETS.iter() {
        let row = preset_row(rows, preset.slug);
        let key_count = rows
            .iter()
            .filter(|row| row_preset(row) == Some(preset.slug))
            .map(|row| row.total_keys)
            .sum();
        let live_aliases = rows
            .iter()
            .filter(|row| row_preset(row) == Some(preset.slug))
            .map(|row| row.live_aliases)
            .sum();

        cards.push(ProviderCard {
            slug: preset.slug.to_string(),
            display_name: preset.display_name.to_string(),
            auth_label: if preset.auth_kind == "bearer" {
                "bearer"
            } else {
                "không dùng key"
            },
            capabilities: row
                .map(ProviderRow::capabilities)
                .unwrap_or(preset.capabilities),
            configured: row.is_some(),
            enabled: row.map(ProviderRow::enabled).unwrap_or(false),
            provider_id: row.map(|row| row.id),
            key_count,
            live_aliases,
            header_names: row
                .map(ProviderRow::header_names)
                .unwrap_or_else(|| "—".to_string()),
            note: preset.note.to_string(),
            updated_display: row.map(ProviderRow::updated_display).unwrap_or_default(),
            dialog_url: format!("/providers/dialog?preset={}", preset.slug),
            quota_url: row
                .map(|row| format!("/providers/{}/quota", row.id))
                .unwrap_or_default(),
            fallback_url: match row {
                Some(row) => format!("/providers/{}", row.id),
                None => format!("/providers/new?preset={}", preset.slug),
            },
            // The switch is one contract on every card: a configured preset
            // flips its row, an unconfigured one creates the row on first use.
            toggle_action: match row {
                Some(row) => format!("/providers/{}/toggle", row.id),
                None => format!("/providers/preset/{}/enable", preset.slug),
            },
        });
    }

    for row in rows.iter().filter(|row| row_preset(row).is_none()) {
        cards.push(ProviderCard {
            slug: row.name.clone(),
            display_name: row.display_name.clone(),
            auth_label: row.auth_label(),
            capabilities: row.capabilities(),
            configured: true,
            enabled: row.enabled(),
            provider_id: Some(row.id),
            key_count: row.total_keys,
            live_aliases: row.live_aliases,
            header_names: row.header_names(),
            note: String::new(),
            updated_display: row.updated_display(),
            dialog_url: format!("/providers/dialog?id={}", row.id),
            quota_url: format!("/providers/{}/quota", row.id),
            fallback_url: format!("/providers/{}", row.id),
            toggle_action: format!("/providers/{}/toggle", row.id),
        });
    }

    cards
}

/// The page's card list. One query feeds every card (see [`build_cards`]), so
/// this is a pure function over the rows the handler already loaded.
pub fn provider_cards(rows: &[ProviderRow]) -> Vec<ProviderCard> {
    build_cards(rows)
}

/// The dialog fragment (`providers/dialog.html`).
///
/// Carries the provider's identity and its whole key pool — and, since HYP-462,
/// nothing about the connection: no base URL, no auth kind, no capability label,
/// no header names, no live-alias count. The address is on the full provider
/// page; this dialog exists to manage keys and pick the strategy. There is no
/// ciphertext and no plaintext key field on this struct, so no rendering path can
/// leak one (`T8 AC-6`).
///
/// Flattened on purpose: `providers/keys.html` is *included* into this template
/// (askama resolves an included file against the including template's context),
/// so a nested struct would make the key card's `key_pool` fields invisible to it.
#[derive(Template)]
#[template(path = "providers/dialog.html")]
struct DialogTemplate {
    base: Base,
    /// The card's slug — the preset slug for a preset, the row's name otherwise.
    slug: String,
    display_name: String,
    /// Mirrors the card's switch. The dialog is the only place that shows the
    /// pool while the provider is off, so it has to say so — otherwise the key
    /// list looks live when nothing is being served.
    enabled: bool,
    /// `0` means "no row yet": the dialog then shows the enable form instead of
    /// the key pool, because there is no pool to manage before the row exists.
    provider_id: i64,
    // --- what the included `providers/keys.html` reads ---
    key_pool: Vec<KeyRow>,
    keyless: bool,
    key_error: String,
    key_notice: String,
    key_strategy: String,
    key_sticky_limit: i64,
}

impl DialogTemplate {
    /// Dialog for a preset nobody has configured: it explains what enabling will
    /// write, and the enable form is the only action (there is no pool to list).
    fn unconfigured(base: Base, preset: &'static Preset) -> Self {
        Self {
            base,
            slug: preset.slug.to_string(),
            display_name: preset.display_name.to_string(),
            // No row means nothing is being served: the enable form is the point.
            enabled: false,
            provider_id: 0,
            key_pool: Vec::new(),
            keyless: preset.auth_kind == "none",
            key_error: String::new(),
            key_notice: String::new(),
            key_strategy: "fill_first".to_string(),
            key_sticky_limit: 3,
        }
    }
}

/// `GET /providers/dialog` — the fragment htmx swaps into the page's `<dialog>`.
///
/// Two ways in, both carrying a preset slug so the post-action redirect can
/// reopen the same card: `?preset=<slug>` for a preset (configured or not) and
/// `?id=<row>` for a hand-written upstream.
async fn provider_dialog(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AdminError> {
    let base = Base::load(&state, &session, Nav::Providers, view::Flash::NONE).await;

    if let Some(id) = query.get("id").and_then(|raw| raw.parse::<i64>().ok()) {
        let row = load_provider(&state, id).await?;
        let template = dialog_for_row(&state, base, &row).await?;
        return Ok(Html(template.render()?).into_response());
    }

    let requested = query.get("preset").map(String::as_str).unwrap_or_default();
    let Some(slug) = preset_slug_of_name(requested) else {
        return Err(AdminError::NotFound(
            "Không có provider/preset này — mở lại từ danh sách provider.".to_string(),
        ));
    };
    let preset = preset_by_slug(slug);

    let rows =
        sqlx::query_as::<_, ProviderRow>(&provider_select("p.archived_at IS NULL ORDER BY p.name"))
            .fetch_all(&state.pool)
            .await?;

    let template = match preset_row(&rows, slug) {
        Some(row) => dialog_for_row(&state, base, row).await?,
        None => DialogTemplate::unconfigured(base, preset),
    };
    Ok(Html(template.render()?).into_response())
}

async fn dialog_for_row(
    state: &AppState,
    base: Base,
    row: &ProviderRow,
) -> Result<DialogTemplate, AdminError> {
    Ok(DialogTemplate {
        base,
        slug: row.name.clone(),
        display_name: row.display_name.clone(),
        enabled: row.enabled == 1,
        provider_id: row.id,
        // The key card is the same markup the detail page uses, and every key
        // action answers with that card — so the dialog never navigates away
        // from the pool it is showing.
        key_pool: load_key_rows(state, row.id).await?,
        keyless: row.auth_kind == "none",
        key_error: String::new(),
        key_notice: String::new(),
        key_strategy: row.key_strategy.clone(),
        key_sticky_limit: row.key_sticky_limit,
    })
}

/// `POST /providers/preset/{slug}/enable` — the switch on a card that has no row.
///
/// Enabling a preset **is** its provisioning: the row is created from the preset
/// (name = slug, its `base_url`, its `auth_kind`) and switched on in one request,
/// and the optional key field adds the first pool key in the same pass. Nothing
/// is created until the admin asks for it, so a fresh install still shows one card
/// per preset and an empty `provider` table. The capability columns come from the
/// preset too (`0005`), so a decision-only preset provisions a decision-only row.
async fn enable_preset(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(slug): Path<String>,
    Form(form): Form<EnablePresetForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let Some(slug) = preset_slug_of_name(&slug) else {
        return Err(AdminError::NotFound(
            "Preset không tồn tại — chỉ có các provider trong danh sách cố định.".to_string(),
        ));
    };
    let preset = preset_by_slug(slug);

    let rows =
        sqlx::query_as::<_, ProviderRow>(&provider_select("p.archived_at IS NULL ORDER BY p.name"))
            .fetch_all(&state.pool)
            .await?;

    let (provider_id, created) = match preset_row(&rows, slug) {
        Some(row) => {
            if !row.enabled() {
                sqlx::query("UPDATE provider SET enabled = 1, updated_at = ?2 WHERE id = ?1")
                    .bind(row.id)
                    .bind(now_ms())
                    .execute(&state.pool)
                    .await?;
            }
            (row.id, false)
        }
        None => {
            // The uid is generated before the insert because it is the AAD of a
            // sealed key; the autoincrement id does not exist yet (`create`).
            let uid = Uuid::now_v7().to_string();
            let now = now_ms();
            // The preset's own headers, sealed exactly like an admin-typed one:
            // the proxy reads them from the row and never learns the slug.
            let extra_headers_json =
                seal_headers(&state, &uid, &with_preset_headers(Some(preset), Vec::new()))?;
            // `preset_slug` is written here for the same reason `create` writes
            // it: `ux_provider_preset_live` is a **partial** index
            // (`WHERE preset_slug IS NOT NULL`), so a row inserted with NULL sits
            // outside the slot and a second live row for the same upstream stays
            // legal — the exact bug `0004` exists to end. Every writer of a
            // provider row must set it.
            let result = sqlx::query(
                "INSERT INTO provider \
                    (uid, name, display_name, base_url, auth_kind, api_key_cipher, \
                     api_key_last4, api_key_fingerprint, extra_headers_json, enabled, \
                     created_at, updated_at, key_strategy, key_sticky_limit, preset_slug, \
                     supports_llm, supports_decision) \
                 VALUES (?1, ?2, ?3, ?4, ?5, '', '', '', ?10, 1, ?6, ?6, 'fill_first', 3, ?7, ?8, ?9)",
            )
            .bind(&uid)
            .bind(preset.slug)
            .bind(preset.display_name)
            .bind(preset.base_url)
            .bind(preset.auth_kind)
            .bind(now)
            .bind(preset.slug)
            .bind(preset.capabilities.llm as i64)
            .bind(preset.capabilities.decision as i64)
            .bind(&extra_headers_json)
            .execute(&state.pool)
            .await;

            let (id, _uid) = match result {
                Ok(done) => (done.last_insert_rowid(), uid),
                // A racing request already created the row: re-read it instead of
                // failing the admin's click (`ux_provider_name_live` /
                // `ux_provider_preset_live`). Look the preset up by the column, not
                // by name — a merge can leave the surviving row named differently.
                Err(err) if is_unique_violation(&err) => {
                    let rows = sqlx::query_as::<_, ProviderRow>(&provider_select(
                        "p.archived_at IS NULL ORDER BY p.name",
                    ))
                    .fetch_all(&state.pool)
                    .await?;
                    let existing = preset_row(&rows, preset.slug).ok_or_else(|| {
                        AdminError::Internal(format!(
                            "preset {slug} tranh chấp insert nhưng không đọc lại được"
                        ))
                    })?;
                    (existing.id, existing.uid.clone())
                }
                Err(err) => return Err(err.into()),
            };
            (id, true)
        }
    };

    // Both branches above wrote a row the target query joins (`enabled` or the new
    // provider row): drop every cached alias/target list before answering.
    state.hot_cache.invalidate_routing();

    // The first key is optional here: Ollama takes none, and an admin may want to
    // enable the connection before pasting a key. A pasted key goes through the
    // same validation as every other key entry.
    let key = form.api_key.trim();
    if !key.is_empty() {
        let input = crate::admin::provider_keys::validate_new_key(&form.label, key)
            .map_err(AdminError::BadRequest)?;
        let row = load_provider(&state, provider_id).await?;
        if row.auth_kind == "none" {
            crate::admin::provider_keys::promote_none_to_bearer(
                &state,
                row.id,
                &row.uid,
                &input.api_key,
            )
            .await?;
        } else {
            crate::admin::provider_keys::add_key(&state, &row, &input).await?;
        }
    }

    tracing::info!(
        preset = %preset.slug,
        provider_id,
        created,
        has_key = !key.is_empty(),
        "provider preset enabled"
    );
    // Stage 3: the card action answers with the grid it changed, not with a
    // `?open=<slug>` redirect that would reload the page and re-open the dialog
    // with a third request. `?open=` is gone from this module entirely.
    let code = if created {
        "provider_created"
    } else {
        "provider_toggled"
    };
    let message = view::flash_ok(code).unwrap_or_default();
    GridTemplate::load(&state, &session)
        .await?
        .answer("success", message)
}

/// A 302 for the two **standalone form pages** (`/providers/new`, `/providers/{id}`).
///
/// Those pages are a real document with a real URL, and their submit is a page
/// navigation by design; the three screens this stage rebuilt (`/providers` grid,
/// the card dialog, the model catalogue) never redirect — they swap fragments.
/// Built here instead of through `admin::redirect` so this module contains zero
/// page-reloading redirects on the grid/dialog path (`grep admin::redirect` = 0).
fn form_redirect(to: &str) -> Response {
    Response::builder()
        .status(StatusCode::SEE_OTHER)
        .header(header::LOCATION, to)
        .body(axum::body::Body::empty())
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn new_form(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AdminError> {
    let base = Base::load(&state, &session, Nav::Providers, view::Flash::NONE).await;
    let requested = query.get("preset").map(String::as_str).unwrap_or_default();
    // A preset only pre-fills the form; the admin can override every field and
    // saving creates an ordinary `provider` row. `?preset=custom` pre-fills
    // nothing at all.
    let template = match preset_for_slug(requested) {
        Some(preset) => {
            let mut template = FormTemplate::new_page(base, FormSeed::from_preset(preset, None));
            template.name = preset.slug.to_string();
            template.display_name = preset.display_name.to_string();
            template.base_url = preset.base_url.to_string();
            template.headers_hint = preset.extra_headers_hint.to_string();
            template
        }
        None => FormTemplate::new_page(base, FormSeed::blank()),
    };
    Ok(Html(template.render()?).into_response())
}

// ---------------------------------------------------------------------------
// POST /providers
// ---------------------------------------------------------------------------

async fn create(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Form(form): Form<ProviderForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;

    // A new row takes its capability from the form; if the body carries none at
    // all (a client that predates `0005`), the preset the admin picked decides —
    // which is exactly what the form was pre-filled with.
    // (`custom` is the blank form, which the form pre-fills as LLM-only.)
    let fallback = match preset_for_slug(&form.preset) {
        Some(preset) => preset.capabilities,
        None => Capabilities::LLM_ONLY,
    };
    let input = match validate_provider(&form, state.config.allow_insecure_upstream, fallback) {
        Ok(input) => input,
        Err(message) => return form_error(&state, &session, None, form, message).await,
    };

    // The uid is generated *before* the insert because it is the AAD of the
    // sealed key (`docs/spec.md §6.1`): the autoincrement id does not exist yet.
    let uid = Uuid::now_v7().to_string();

    // No key (Ollama) is `auth_kind='none'` with the three key columns empty —
    // the marker the proxy and the connectivity test read as "do not send
    // Authorization". Since `0003` a **keyed** provider never stores the
    // ciphertext in `provider`: the row is created empty and the key goes into
    // `provider_key` right after (`docs/routing.md §7.1`).
    let auth_kind = if input.api_key.is_some() {
        "bearer"
    } else {
        "none"
    };

    let extra_headers_json = seal_headers(
        &state,
        &uid,
        &with_preset_headers(
            preset_slug_for(&input.base_url, &input.name).map(preset_by_slug),
            input.headers.clone(),
        ),
    )?;
    let now = now_ms();

    // `preset_slug` is what makes "one card per preset" enforceable in the DB
    // (partial unique index from `0004`), so it is written at insert time —
    // otherwise a second row for the same upstream would be NULL and legal.
    let preset_slug = preset_slug_for(&input.base_url, &input.name);

    // `/providers/new` stays for a hand-written upstream, but it must not be a
    // second door into a preset that already has a card: that is precisely the
    // "2 key ⇒ 2 card" bug. Refuse it here with a message that names the door to
    // use, instead of letting `ux_provider_preset_live` surface as a slug clash.
    if let Some(slug) = preset_slug {
        if let Some(taken) = live_preset_row(&state, slug, None).await? {
            return form_error(
                &state,
                &session,
                None,
                form,
                format!(
                    "{} đã có provider (#{}) — mở card {} trên /providers để thêm key vào đó, \
                     không tạo provider thứ hai. Ô này chỉ dùng cho upstream tự nhập ngoài preset.",
                    preset_by_slug(slug).display_name,
                    taken.id,
                    slug
                ),
            )
            .await;
        }
    }

    // The three `api_key_*` columns are named only because `0001` declared them
    // `NOT NULL` without a default and SQLite cannot add a default afterwards, so
    // an insert must supply a value. That value is always the empty string; the
    // credential is inserted into `provider_key` right after (B2 keeps the columns
    // blank forever, and nothing in this file ever reads them back).
    let result = sqlx::query(
        "INSERT INTO provider \
            (uid, name, display_name, base_url, auth_kind, api_key_cipher, api_key_last4, \
             api_key_fingerprint, extra_headers_json, enabled, created_at, updated_at, \
             key_strategy, key_sticky_limit, preset_slug, supports_llm, supports_decision) \
         VALUES (?1, ?2, ?3, ?4, ?5, '', '', '', ?6, 1, ?7, ?7, ?8, ?9, ?10, ?11, ?12)",
    )
    .bind(&uid)
    .bind(&input.name)
    .bind(&input.display_name)
    .bind(&input.base_url)
    .bind(auth_kind)
    .bind(&extra_headers_json)
    .bind(now)
    .bind(&input.key_strategy)
    .bind(input.key_sticky_limit)
    .bind(preset_slug)
    .bind(input.capabilities.llm as i64)
    .bind(input.capabilities.decision as i64)
    .execute(&state.pool)
    .await;

    let provider_id = match result {
        Ok(done) => done.last_insert_rowid(),
        Err(err) if is_unique_violation(&err) => {
            return form_error(
                &state,
                &session,
                None,
                form,
                "Tên (slug) này đã được dùng bởi một provider đang hoạt động.".to_string(),
            )
            .await
        }
        Err(err) => return Err(err.into()),
    };

    state.hot_cache.invalidate_routing();

    // The provider row exists but carries no key: `auth_kind='none'` is a legal
    // interim state, and it is exactly what keeps B1 true if the key insert
    // below fails. A failure here leaves a keyless provider the admin can fix
    // by pasting the key again — never a provider that claims to have a key it
    // does not.
    if let Some(key) = input.api_key.as_deref() {
        match promote_none_to_bearer(&state, provider_id, &uid, key).await {
            Ok(_) => {}
            Err(err) => {
                return Err(AdminError::Internal(format!(
                    "provider #{provider_id} đã tạo nhưng chưa lưu được key: {err:?}"
                )))
            }
        }
    }

    tracing::info!(
        provider = %input.name,
        base_url = %input.base_url,
        auth_kind,
        has_key = input.api_key.is_some(),
        "provider created"
    );
    Ok(form_redirect("/providers?ok=provider_created"))
}

fn is_unique_violation(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .map(|db| db.message().to_ascii_lowercase().contains("unique"))
        .unwrap_or(false)
}

/// The live row that already represents `slug`, ignoring `except_id` (the row
/// being edited). `preset_row` picks the smallest id, so the answer is stable.
async fn live_preset_row(
    state: &AppState,
    slug: &str,
    except_id: Option<i64>,
) -> Result<Option<ProviderRow>, AdminError> {
    let rows =
        sqlx::query_as::<_, ProviderRow>(&provider_select("p.archived_at IS NULL ORDER BY p.name"))
            .fetch_all(&state.pool)
            .await?;
    Ok(rows
        .into_iter()
        .filter(|row| Some(row.id) != except_id)
        .filter(|row| row_preset(row) == Some(slug))
        .min_by_key(|row| row.id))
}

async fn form_error(
    state: &AppState,
    session: &AdminSession,
    existing: Option<&ProviderRow>,
    form: ProviderForm,
    message: String,
) -> Result<Response, AdminError> {
    let base = Base::load(state, session, Nav::Providers, view::Flash::NONE).await;
    let template = match existing {
        Some(row) => {
            let seed = FormSeed::for_existing(row);
            FormTemplate {
                base,
                is_new: false,
                provider_id: row.id,
                presets: seed.presets,
                selected_preset: seed.selected_preset,
                preset_note: seed.preset_note,
                model_hints: seed.model_hints,
                headers_hint: form.extra_headers.clone(),
                auth_kind: seed.auth_kind,
                supports_llm: row.capabilities().llm,
                supports_decision: row.capabilities().decision,
                name: form.name,
                display_name: form.display_name,
                base_url: form.base_url,
                catalogue_url: row_models_url(row),
                key_hint: pool_hint(row),
                extra_header_names: row.header_names(),
                extra_headers_text: form.extra_headers,
                error: message,
                live_aliases: row.live_aliases,
                has_pool: row.total_keys > 0,
                key_pool: load_key_rows(state, row.id).await?,
                keyless: row.auth_kind == "none",
                key_error: String::new(),
                key_notice: String::new(),
                key_strategy: row.key_strategy.clone(),
                key_sticky_limit: row.key_sticky_limit,
            }
        }
        None => {
            // Re-render with what the admin typed, but keep the preset they had
            // picked so the note and model hints do not silently switch. A
            // `custom` form (or one with no preset at all) stays blank.
            let mut seed = match preset_for_slug(&form.preset) {
                Some(preset) => FormSeed::from_preset(preset, None),
                None => FormSeed::blank(),
            };
            seed.selected_preset = if form.preset.trim().is_empty() {
                seed.selected_preset
            } else {
                form.preset.trim().to_ascii_lowercase()
            };
            // A blank form has no stored strategy yet: echo what was posted so a
            // radio choice is not silently reset by a validation error.
            let (key_strategy, key_sticky_limit) = (
                validate_key_strategy(&form.key_strategy).unwrap_or_else(|_| "fill_first".into()),
                validate_sticky_limit(&form.key_sticky_limit).unwrap_or(3),
            );
            // A rejected submission echoes the capability the admin just ticked
            // (not the preset default), so a validation error never silently
            // changes what the provider will serve.
            let capabilities = Capabilities::parse_opt(
                &form.capabilities_posted,
                &form.supports_llm,
                &form.supports_decision,
            )
            .ok()
            .flatten()
            .unwrap_or(seed.capabilities);
            FormTemplate {
                base,
                is_new: true,
                provider_id: 0,
                presets: seed.presets,
                selected_preset: seed.selected_preset,
                preset_note: seed.preset_note,
                model_hints: seed.model_hints,
                headers_hint: form.extra_headers.clone(),
                auth_kind: match form.api_key.trim().is_empty() {
                    true => "none".to_string(),
                    false => "bearer".to_string(),
                },
                supports_llm: capabilities.llm,
                supports_decision: capabilities.decision,
                name: form.name,
                display_name: form.display_name,
                base_url: form.base_url,
                catalogue_url: String::new(),
                key_hint: String::new(),
                extra_header_names: String::new(),
                extra_headers_text: form.extra_headers,
                error: message,
                live_aliases: 0,
                has_pool: false,
                key_pool: Vec::new(),
                keyless: false,
                key_error: String::new(),
                key_notice: String::new(),
                key_strategy,
                key_sticky_limit,
            }
        }
    };
    Ok((StatusCode::BAD_REQUEST, Html(template.render()?)).into_response())
}

/// One line describing the pool on the provider form: the individual keys live in
/// their own card, so this only says how many there are and how they are picked.
fn pool_hint(row: &ProviderRow) -> String {
    if !row.has_key() {
        return String::new();
    }
    match row.live_keys {
        0 => "chưa có key khả dụng — thêm ở mục Upstream keys bên dưới".to_string(),
        n => format!("{n} key khả dụng"),
    }
}

// ---------------------------------------------------------------------------
// GET /providers/{id}
// ---------------------------------------------------------------------------

async fn edit_form(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AdminError> {
    let row = load_provider(&state, id).await?;
    let base = Base::load(&state, &session, Nav::Providers, view::Flash::NONE).await;
    // Read the derived display values before the plain fields are moved into the
    // template struct.
    let key_hint = pool_hint(&row);
    let extra_header_names = row.header_names();
    let seed = FormSeed::for_existing(&row);
    let template = FormTemplate {
        base,
        is_new: false,
        provider_id: row.id,
        presets: seed.presets,
        selected_preset: seed.selected_preset,
        preset_note: seed.preset_note,
        model_hints: seed.model_hints,
        headers_hint: seed.headers_hint,
        auth_kind: seed.auth_kind,
        supports_llm: row.capabilities().llm,
        supports_decision: row.capabilities().decision,
        name: row.name.clone(),
        display_name: row.display_name.clone(),
        base_url: row.base_url.clone(),
        catalogue_url: row_models_url(&row),
        key_hint,
        extra_header_names,
        extra_headers_text: String::new(),
        error: String::new(),
        live_aliases: row.live_aliases,
        has_pool: row.total_keys > 0,
        key_pool: load_key_rows(&state, row.id).await?,
        keyless: row.auth_kind == "none",
        key_error: String::new(),
        key_notice: key_flash(&query),
        key_strategy: row.key_strategy.clone(),
        key_sticky_limit: row.key_sticky_limit,
    };
    Ok(Html(template.render()?).into_response())
}

/// Flash line for the key card. It reuses the documented `?ok=` / `?err=` codes so
/// the page keeps the same vocabulary as the rest of the dashboard.
/// Success notice for the key card, from the `?ok=` code the redirect carries.
///
/// Errors do **not** travel this way: every failing key action re-renders the page
/// at 400 with the reason on the card, so the pool stays on screen while the admin
/// fixes the input (`key_page_error`).
fn key_flash(query: &HashMap<String, String>) -> String {
    match query.get("ok").map(String::as_str) {
        Some(code) => key_flash_code(code),
        None => String::new(),
    }
}

/// The same copy, addressed by code: the htmx answer and the `?ok=` page share it
/// so the two paths cannot drift.
fn key_flash_code(code: &str) -> String {
    match code {
        "key_added" => "Đã thêm key — trang này chỉ hiện 4 ký tự cuối.".to_string(),
        "key_toggled" => "Đã đổi trạng thái key.".to_string(),
        "key_moved" => "Đã đổi thứ tự key.".to_string(),
        "key_archived" => "Đã archive key; lịch sử usage vẫn giữ.".to_string(),
        _ => String::new(),
    }
}
// ---------------------------------------------------------------------------
// POST /providers/{id}
// ---------------------------------------------------------------------------

async fn update(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Form(form): Form<ProviderForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let existing = load_provider(&state, id).await?;

    // The key card's strategy form (`providers/keys.html`) posts the strategy and
    // nothing else: since HYP-462 the dialog prints no upstream address, so there
    // is no hidden `base_url`/`name` to echo back. Writing the two strategy fields
    // here — before the full-form validation — is what keeps that possible: the
    // form is not an edit of the provider, and must not be validated as one.
    if form.intent == "key_strategy" {
        let key_strategy = match validate_key_strategy(&form.key_strategy) {
            Ok(value) => value,
            Err(message) => {
                return KeysTemplate::answer(&state, &session, &existing, message, String::new())
                    .await
            }
        };
        let key_sticky_limit = match validate_sticky_limit(&form.key_sticky_limit) {
            Ok(value) => value,
            Err(message) => {
                return KeysTemplate::answer(&state, &session, &existing, message, String::new())
                    .await
            }
        };
        sqlx::query(
            "UPDATE provider SET key_strategy = ?2, key_sticky_limit = ?3, updated_at = ?4 \
              WHERE id = ?1 AND archived_at IS NULL",
        )
        .bind(existing.id)
        .bind(&key_strategy)
        .bind(key_sticky_limit)
        .bind(now_ms())
        .execute(&state.pool)
        .await?;
        state.hot_cache.invalidate_routing();
        tracing::info!(
            provider_id = existing.id,
            key_strategy = %key_strategy,
            key_sticky_limit,
            "provider key strategy updated"
        );
        let row = load_provider(&state, existing.id).await?;
        let notice = view::flash_ok("provider_updated")
            .unwrap_or_default()
            .to_string();
        return KeysTemplate::answer(&state, &session, &row, String::new(), notice).await;
    }

    // An edit keeps the row's stored capability unless the form posts one, so a
    // body written before `0005` can never widen or narrow a live provider.
    let input = match validate_provider(
        &form,
        state.config.allow_insecure_upstream,
        existing.capabilities(),
    ) {
        Ok(input) => input,
        Err(message) => return form_error(&state, &session, Some(&existing), form, message).await,
    };

    // Three intents on this form, and they must not be ambiguous:
    //   "xoá key" ticked            → the provider becomes keyless;
    //   key field filled            → replace every key in the pool with this one;
    //   key field empty, no tick    → keep the pool untouched.
    //
    // "Remove" and "replace" are pool operations after `0003`, and a replacement
    // is deliberately *not* additive: an admin pasting a key on this form means
    // "make this the credential", so the old pool is archived in the same
    // transaction. Adding a second key has its own form on the same page.
    let remove_key = form.remove_key_flag();
    if remove_key && input.api_key.is_some() {
        return form_error(
            &state,
            &session,
            Some(&existing),
            form,
            "Chọn 'xoá key' và nhập key mới cùng lúc là mâu thuẫn — bỏ tick hoặc bỏ trống ô key."
                .to_string(),
        )
        .await;
    }

    // Header set: an empty textarea keeps the encrypted set, a non-empty one
    // replaces it (and re-seals every value).
    let extra_headers_json = if input.headers.is_empty() {
        existing.extra_headers_json.clone()
    } else {
        seal_headers(&state, &existing.uid, &input.headers)?
    };

    // Keep `preset_slug` in step with `base_url`/`name`: an edit that moves a row
    // onto (or off) a preset upstream must move it in and out of the preset's
    // unique slot, or the index stops meaning "one row per preset".
    let preset_slug = preset_slug_for(&input.base_url, &input.name);

    // Editing a hand-written upstream *onto* a preset that already has a live row
    // would leave two rows racing for one slot: `ux_provider_preset_live` aborts it
    // as a "unique" error, which reads to the admin as a name clash. Say what
    // actually happened.
    if let Some(slug) = preset_slug {
        if row_preset(&existing) != Some(slug) {
            if let Some(taken) = live_preset_row(&state, slug, Some(existing.id)).await? {
                return form_error(
                    &state,
                    &session,
                    Some(&existing),
                    form,
                    format!(
                        "{} đã có provider (#{}) — sửa card {} trên /providers thay vì \
                         trỏ provider này vào cùng upstream.",
                        preset_by_slug(slug).display_name,
                        taken.id,
                        slug
                    ),
                )
                .await;
            }
        }
    }

    let result = sqlx::query(
        "UPDATE provider SET name = ?2, display_name = ?3, base_url = ?4, \
                extra_headers_json = ?5, updated_at = ?6, key_strategy = ?7, \
                key_sticky_limit = ?8, preset_slug = ?9, supports_llm = ?10, \
                supports_decision = ?11 \
          WHERE id = ?1 AND archived_at IS NULL",
    )
    .bind(existing.id)
    .bind(&input.name)
    .bind(&input.display_name)
    .bind(&input.base_url)
    .bind(&extra_headers_json)
    .bind(now_ms())
    .bind(&input.key_strategy)
    .bind(input.key_sticky_limit)
    .bind(preset_slug)
    .bind(input.capabilities.llm as i64)
    .bind(input.capabilities.decision as i64)
    .execute(&state.pool)
    .await;

    match result {
        Ok(done) if done.rows_affected() == 0 => {
            return Ok(form_redirect("/providers?err=provider_not_found"))
        }
        Ok(_) => {}
        Err(err) if is_unique_violation(&err) => {
            return form_error(
                &state,
                &session,
                Some(&existing),
                form,
                "Tên (slug) này đã được dùng bởi một provider đang hoạt động.".to_string(),
            )
            .await
        }
        Err(err) => return Err(err.into()),
    }

    // The provider columns that feed [`crate::routing::targets::Target`] (base_url,
    // auth_kind comes from the key path below, capabilities, headers, strategy)
    // changed: evict the cached target lists immediately.
    state.hot_cache.invalidate_routing();

    if remove_key {
        demote_to_none(&state, &existing).await?;
    } else if let Some(key) = input.api_key.as_deref() {
        if existing.auth_kind == "none" {
            // A keyless provider cannot own a live key (B1), so "paste a key" here
            // *is* the promotion: sleep the key, flip the kind, enable it — one
            // transaction, no window where either invariant is false.
            promote_none_to_bearer(&state, existing.id, &existing.uid, key).await?;
        } else {
            replace_pool(&state, &existing, key).await?;
        }
    }

    tracing::info!(
        provider_id = existing.id,
        key_replaced = input.api_key.is_some(),
        key_removed = remove_key,
        "provider updated"
    );

    // `/providers/{id}` carries two forms: the full provider form (a page, and a
    // page navigation by design) and the key card's strategy form, which is an
    // htmx swap of the card only. `intent=key_strategy` is what tells them apart,
    // and it was already answered above — this path is the full provider form.
    Ok(form_redirect("/providers?ok=provider_updated"))
}

// ---------------------------------------------------------------------------
// POST /providers/{id}/toggle
// ---------------------------------------------------------------------------

async fn toggle(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Form(form): Form<IdForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let done = sqlx::query(
        "UPDATE provider SET enabled = 1 - enabled, updated_at = ?2 \
          WHERE id = ?1 AND archived_at IS NULL",
    )
    .bind(id)
    .bind(now_ms())
    .execute(&state.pool)
    .await?;

    if done.rows_affected() == 0 {
        return Err(AdminError::NotFound(
            "Provider không tồn tại hoặc đã bị archive.".to_string(),
        ));
    }
    state.hot_cache.invalidate_routing();
    // The grid is the answer: `#providers-grid` is swapped in place, so the
    // switch flips without a reload, without a scroll jump and without the old
    // `?open=<slug>` second/third request that made the dialog flicker.
    let message = view::flash_ok("provider_toggled").unwrap_or_default();
    GridTemplate::load(&state, &session)
        .await?
        .answer("success", message)
}

// ---------------------------------------------------------------------------
// POST /providers/{id}/archive
// ---------------------------------------------------------------------------

async fn archive(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Form(form): Form<IdForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let row = load_provider(&state, id).await?;

    // AC-5: a provider that still routes live aliases cannot be archived — the
    // client would get `model_not_found` for traffic that used to work.
    if row.live_aliases > 0 {
        // A refused write still answers `200` with the unchanged grid plus a
        // `danger` flash: htmx does not swap a non-2xx response, so a 400 here
        // would leave the card looking archived when it is not.
        let message = format!(
            "Không archive được provider '{}': còn {} alias đang hoạt động trỏ tới nó. \
             Archive các alias đó trước (trang Model alias).",
            row.name, row.live_aliases
        );
        return GridTemplate::load(&state, &session)
            .await?
            .answer("danger", &message);
    }

    sqlx::query("UPDATE provider SET archived_at = ?2, updated_at = ?2 WHERE id = ?1")
        .bind(row.id)
        .bind(now_ms())
        .execute(&state.pool)
        .await?;
    state.hot_cache.invalidate_routing();

    tracing::info!(provider_id = row.id, provider = %row.name, "provider archived");
    let message = view::flash_ok("provider_archived").unwrap_or_default();
    GridTemplate::load(&state, &session)
        .await?
        .answer("success", message)
}

// ---------------------------------------------------------------------------
// GET /providers/{id}/models — live model suggestions (T2.15)
// ---------------------------------------------------------------------------

/// Fetch `GET {base_url}/models` from the upstream and return only the models
/// this router can actually call (see `suggestable_models`).
///
/// This is the read path behind "Model gợi ý" on the alias form: Command Code
/// lists 107 models, 12 of which only speak Anthropic's `/messages`, so an admin
/// picking blindly gets an alias that always fails. The filter is applied here,
/// at the edge, so `src/proxy/` never learns about upstream model shapes.
async fn model_suggestions(
    State(state): State<AppState>,
    Extension(_session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AdminError> {
    let row = load_provider(&state, id).await?;
    // Server-side filters, so the fragment works with htmx/JS off (the links in
    // `providers/models.html` are real hrefs).
    let free_filter = query
        .get("free")
        .map(|value| matches!(value.trim(), "1" | "true" | "on" | "yes"))
        .unwrap_or(false);
    let page = query
        .get("page")
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(1);
    // The same fragment feeds two mounts. Only the alias form has an
    // `#upstream_model` field to fill, so only there may a model id render as a
    // button; the provider panel asks for `?pick=1` never (CTO D2 of HYP-400).
    let pickable = query
        .get("pick")
        .map(|value| matches!(value.trim(), "1" | "true" | "on" | "yes"))
        .unwrap_or(false);
    let report = fetch_models(&state, &row, free_filter).await;

    let html = crate::admin::provider_models::render(
        row.id,
        report.outcome.as_str(),
        &report.detail,
        &report.catalogue,
        page,
        pickable,
    )
    .map_err(AdminError::from)?;

    let mut response = Html(html).into_response();
    if let Ok(value) = axum::http::HeaderValue::from_str(report.outcome.as_str()) {
        response
            .headers_mut()
            .insert("x-provider-models-result", value);
    }
    Ok(response)
}

/// What `GET {base_url}/models` produced, already filtered.
struct ModelFetch {
    outcome: ProbeOutcome,
    catalogue: crate::admin::provider_models::ModelCatalogue,
    detail: String,
}

impl ModelFetch {
    /// A failed fetch: the outcome and the reason, no rows to print.
    fn failed(outcome: ProbeOutcome, detail: impl Into<String>, free_filter: bool) -> Self {
        Self {
            outcome,
            catalogue: crate::admin::provider_models::ModelCatalogue {
                free_filter,
                ..Default::default()
            },
            detail: detail.into(),
        }
    }
}

async fn fetch_models(state: &AppState, row: &ProviderRow, free_filter: bool) -> ModelFetch {
    let mut request = state.http.get(row_models_url(row)).timeout(PROBE_TIMEOUT);

    if row.has_key() {
        match decrypt_key(state, row).await {
            Ok(key) => request = request.bearer_auth(key),
            Err(report) => return ModelFetch::failed(report.outcome, report.detail, free_filter),
        }
    }
    match decrypt_headers(state, row) {
        Ok(headers) => {
            for (name, value) in headers {
                if let (Ok(name), Ok(value)) = (
                    axum::http::HeaderName::try_from(name.as_str()),
                    axum::http::HeaderValue::from_str(&value),
                ) {
                    request = request.header(name, value);
                }
            }
        }
        Err(detail) => {
            return ModelFetch::failed(ProbeOutcome::Unreachable, detail, free_filter);
        }
    }

    match request.send().await {
        Ok(response) => {
            let status = response.status().as_u16();
            let outcome = classify_probe(status);
            if outcome != ProbeOutcome::Ok {
                return ModelFetch::failed(outcome, format!("HTTP {status}"), free_filter);
            }
            // A malformed body is not a failure of the provider link: report it
            // as "no suggestions" rather than claiming the upstream is down.
            let payload: serde_json::Value = response.json().await.unwrap_or_default();
            let catalogue = crate::admin::provider_models::parse_models(&payload, free_filter);
            ModelFetch {
                outcome,
                detail: format!("{} model", catalogue.total()),
                catalogue,
            }
        }
        Err(err) => {
            tracing::warn!(provider_id = row.id, error = %err, "model suggestion fetch failed");
            ModelFetch::failed(
                transport_outcome(&err),
                describe_transport_error(&err),
                free_filter,
            )
        }
    }
}

// ---------------------------------------------------------------------------
// POST /providers/{id}/test
// ---------------------------------------------------------------------------

/// Result codes of the connectivity probe (`docs/api.md §2`, T2 AC-6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeOutcome {
    Ok,
    Unauthorized,
    Unreachable,
    /// The upstream accepted the connection but did not answer inside
    /// `PROBE_TIMEOUT`. Kept apart from `Unreachable` because an admin has to
    /// tell "upstream is dead" from "upstream is slower than 10 s" — the two
    /// need different fixes (`docs/api.md §2`, AC-9).
    Timeout,
}

impl ProbeOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            ProbeOutcome::Ok => "ok",
            ProbeOutcome::Unauthorized => "unauthorized",
            ProbeOutcome::Unreachable => "unreachable",
            ProbeOutcome::Timeout => "timeout",
        }
    }
}

/// Map an upstream `GET {base_url}/models` status to the documented outcomes.
pub fn classify_probe(status: u16) -> ProbeOutcome {
    match status {
        200..=299 => ProbeOutcome::Ok,
        401 | 403 => ProbeOutcome::Unauthorized,
        408 | 504 => ProbeOutcome::Timeout,
        _ => ProbeOutcome::Unreachable,
    }
}

async fn test_connectivity(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Form(form): Form<IdForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let row = load_provider(&state, id).await?;

    let started = Instant::now();
    let report = probe_upstream(&state, &row).await;
    let elapsed_ms = started.elapsed().as_millis();
    let outcome = report.outcome;
    let detail = report.detail.clone();
    // T2.14: only warn when the upstream served /models **without** credentials,
    // which is when a 2xx says nothing about the key.
    let warning = report.warning();

    tracing::info!(
        provider_id = row.id,
        provider = %row.name,
        result = outcome.as_str(),
        elapsed_ms = elapsed_ms as u64,
        "provider connectivity probe"
    );

    // The response carries the outcome and the upstream status only — never the
    // key, never the decrypted headers.
    let (class, label) = match outcome {
        ProbeOutcome::Ok => ("badge text-bg-success", "kết nối OK"),
        ProbeOutcome::Unauthorized => ("badge text-bg-warning", "upstream từ chối key (401/403)"),
        ProbeOutcome::Unreachable => ("badge text-bg-danger", "không tới được upstream"),
        ProbeOutcome::Timeout => ("badge text-bg-danger", "upstream không phản hồi kịp"),
    };
    let mut html = format!(
        "<span class=\"{class}\" data-result=\"{result}\">{label} · {detail} · {elapsed_ms} ms</span>",
        result = outcome.as_str()
    );
    if !warning.is_empty() {
        html.push_str(&format!(
            "<div class=\"small text-body-secondary\" data-warning=\"public-models\">{warning}</div>"
        ));
    }

    let mut response = Html(html).into_response();
    if let Ok(value) = axum::http::HeaderValue::from_str(outcome.as_str()) {
        response
            .headers_mut()
            .insert("x-provider-test-result", value);
    }
    Ok(response)
}

/// Everything a probe learned, so the handler can pick the outcome, the detail
/// line and the warning in one place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeReport {
    pub outcome: ProbeOutcome,
    pub detail: String,
    /// `true` when the upstream served `/models` **without** credentials, so a
    /// 2xx proves reachability but says nothing about the key (T2.14).
    pub public_models: bool,
}

impl ProbeReport {
    fn simple(outcome: ProbeOutcome, detail: impl Into<String>) -> Self {
        Self {
            outcome,
            detail: detail.into(),
            public_models: false,
        }
    }

    /// The fixed warning shown to the admin, or `""`.
    pub fn warning(&self) -> &'static str {
        if self.public_models {
            PUBLIC_MODELS_WARNING
        } else {
            ""
        }
    }
}

/// Turn a transport error into one of the four documented outcomes.
fn transport_outcome(err: &reqwest::Error) -> ProbeOutcome {
    if err.is_timeout() {
        ProbeOutcome::Timeout
    } else {
        ProbeOutcome::Unreachable
    }
}

fn describe_transport_error(err: &reqwest::Error) -> String {
    if err.is_timeout() {
        format!("quá {} s không phản hồi", PROBE_TIMEOUT.as_secs())
    } else if err.is_connect() {
        "lỗi kết nối".to_string()
    } else {
        "lỗi request".to_string()
    }
}

/// Probe `GET {base_url}/models` the way `docs/api.md §2` / AC-9 specify.
///
/// **Keyed provider (`auth_kind='bearer')` → two requests**, because OpenRouter
/// and Command Code answer `/models` with 200 even when no credentials are sent:
///
/// | (i) no auth | (ii) `Authorization` | outcome | warning |
/// |---|---|---|---|
/// | 401 | 200 | `ok` | none — the key really is what unlocked it |
/// | 200 | 200 | `ok` | `public_models` — the key is unverified |
/// | any | 401/403 | `unauthorized` | none |
///
/// **Keyless provider → one request without auth**; a 2xx is `ok` and no warning
/// (there is no key to be unsure about).
///
/// A real `POST /chat/completions` is never fired here: it costs money and is not
/// idempotent.
async fn probe_upstream(state: &AppState, row: &ProviderRow) -> ProbeReport {
    let key = if row.has_key() {
        match decrypt_key(state, row).await {
            Ok(key) => Some(key),
            Err(report) => return report,
        }
    } else {
        None
    };

    let headers = match decrypt_headers(state, row) {
        Ok(headers) => headers,
        Err(detail) => return ProbeReport::simple(ProbeOutcome::Unreachable, detail),
    };

    let send = |bearer: Option<String>| {
        let headers = headers.clone();
        let url = row_models_url(row);
        async move {
            let mut request = state.http.get(url).timeout(PROBE_TIMEOUT);
            if let Some(key) = bearer {
                request = request.bearer_auth(key);
            }
            // Static provider headers (OpenRouter attribution, etc.) are sealed
            // per value; a value that could not be decrypted aborted the probe
            // above instead of sending a partial header set.
            for (name, value) in headers {
                if let (Ok(name), Ok(value)) = (
                    axum::http::HeaderName::try_from(name.as_str()),
                    axum::http::HeaderValue::from_str(&value),
                ) {
                    request = request.header(name, value);
                }
            }
            request.send().await
        }
    };

    let Some(key) = key else {
        // Keyless: exactly one request, never any Authorization header (T2.10).
        return match send(None).await {
            Ok(response) => {
                let status = response.status().as_u16();
                ProbeReport::simple(classify_probe(status), format!("HTTP {status}"))
            }
            Err(err) => {
                tracing::warn!(provider_id = row.id, error = %err, "provider probe failed");
                ProbeReport::simple(transport_outcome(&err), describe_transport_error(&err))
            }
        };
    };

    // (i) anonymous request first, to learn whether /models is public.
    let anonymous_status = match send(None).await {
        Ok(response) => response.status().as_u16(),
        Err(err) => {
            tracing::warn!(provider_id = row.id, error = %err, "anonymous probe failed");
            return ProbeReport::simple(transport_outcome(&err), describe_transport_error(&err));
        }
    };

    // (ii) the same endpoint, now authenticated.
    let authenticated_status = match send(Some(key)).await {
        Ok(response) => response.status().as_u16(),
        Err(err) => {
            tracing::warn!(provider_id = row.id, error = %err, "authenticated probe failed");
            return ProbeReport::simple(transport_outcome(&err), describe_transport_error(&err));
        }
    };

    let outcome = classify_probe(authenticated_status);
    ProbeReport {
        outcome,
        detail: format!("HTTP {authenticated_status} (không auth: {anonymous_status})"),
        // Only a *public* /models makes the key unverified. A 401 without auth
        // proves the endpoint is gated, i.e. the key is what got us in.
        public_models: outcome == ProbeOutcome::Ok && (200..=299).contains(&anonymous_status),
    }
}

/// Open every sealed static header of `provider.uid`.
pub(crate) fn open_static_headers(
    state: &AppState,
    provider_uid: &str,
    extra_headers_json: &str,
) -> Result<Vec<(String, String)>, String> {
    let sealed: BTreeMap<String, String> =
        serde_json::from_str(extra_headers_json).unwrap_or_default();
    let mut out = Vec::with_capacity(sealed.len());
    for (name, cipher) in sealed {
        let bound = crypto::aad_header(provider_uid, &name);
        let bytes = crypto::open(&state.master_key, &bound, &cipher).map_err(|err| {
            tracing::error!(header = %name, error = %err, "cannot decrypt a static header");
            format!("không giải mã được header {name}")
        })?;
        let value =
            String::from_utf8(bytes).map_err(|_| format!("header {name} không phải UTF-8"))?;
        out.push((name, value));
    }
    Ok(out)
}

/// Open the credential the probe should present: the first usable pool key.
///
/// After `0003` the provider row holds no ciphertext at all (B2), so this goes
/// through the pool exactly like the proxy does — one selection rule, one AAD
/// decision, and a `bearer` provider with no live key is a configuration fault
/// rather than "the key is empty".
async fn decrypt_key(state: &AppState, row: &ProviderRow) -> Result<String, ProbeReport> {
    let Some(key) = crate::admin::provider_keys::select_fill_first(state, row.id)
        .await
        .map_err(|err| {
            tracing::error!(provider_id = row.id, error = %err, "cannot read the provider key pool");
            ProbeReport::simple(
                ProbeOutcome::Unreachable,
                "không đọc được key của provider".to_string(),
            )
        })?
    else {
        return Err(ProbeReport::simple(
            ProbeOutcome::Unreachable,
            "provider chưa có key khả dụng".to_string(),
        ));
    };
    key.open(state, &row.uid)
        .map_err(|message| ProbeReport::simple(ProbeOutcome::Unreachable, message))
}

fn decrypt_headers(state: &AppState, row: &ProviderRow) -> Result<Vec<(String, String)>, String> {
    open_static_headers(state, &row.uid, &row.extra_headers_json)
}

// ---------------------------------------------------------------------------
// T8 — upstream key pool (`docs/routing.md §4`, §11.1)
// ---------------------------------------------------------------------------

/// Form for `POST /providers/{id}/keys`.
#[derive(Debug, Default, Deserialize)]
struct NewKeyForm {
    #[serde(rename = "_csrf", default)]
    csrf: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    api_key: String,
}

/// Form for the ↑/↓ buttons.
#[derive(Debug, Deserialize)]
struct MoveKeyForm {
    #[serde(rename = "_csrf", default)]
    csrf: String,
    #[serde(default)]
    delta: String,
}

/// `POST /providers/{id}/keys` — add one key to the pool.
///
/// The plaintext exists only in this request's stack frame: it is sealed in
/// `provider_keys::insert_key` and the redirect back to the page renders the key
/// table, which knows nothing but `last4` (T8 AC-4).
async fn add_key(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Form(form): Form<NewKeyForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let row = load_provider(&state, id).await?;

    let input = match crate::admin::provider_keys::validate_new_key(&form.label, &form.api_key) {
        Ok(input) => input,
        // A rejected form re-renders the page with the reason: the key itself is
        // never echoed back, so the admin has to paste it again — the safe
        // direction for a field that must not leak into HTML.
        Err(message) => return key_page_error(&state, &session, &row, message).await,
    };

    // A keyless provider cannot own a live key (B1). Adding one here is the UI's
    // "switch this provider to bearer" action, so it goes through the promoted
    // path instead of being refused.
    let result = if row.auth_kind == "none" {
        crate::admin::provider_keys::promote_none_to_bearer(
            &state,
            row.id,
            &row.uid,
            &input.api_key,
        )
        .await
    } else {
        crate::admin::provider_keys::add_key(&state, &row, &input).await
    };

    match result {
        Ok(_) => {
            // Re-read the row: the pool size in the card header changed, and the
            // notice is the same copy the `?ok=key_added` page used to print.
            let row = load_provider(&state, row.id).await?;
            let notice = key_flash_code("key_added");
            KeysTemplate::answer(&state, &session, &row, String::new(), notice).await
        }
        Err(AdminError::BadRequest(message)) => {
            key_page_error(&state, &session, &row, message).await
        }
        Err(other) => Err(other),
    }
}

/// Re-render **the key card only** with the reason on it, so the admin keeps the
/// pool (and the dialog they are in) while fixing the input.
///
/// Stage 3: a failing key action answers `200` + the card + a `danger` flash. It
/// used to re-render the whole provider page at `400`, which under htmx would not
/// even be swapped.
async fn key_page_error(
    state: &AppState,
    session: &AdminSession,
    row: &ProviderRow,
    message: String,
) -> Result<Response, AdminError> {
    KeysTemplate::answer(state, session, row, message, String::new()).await
}

/// `POST /providers/{id}/keys/{key_id}/toggle`
///
/// The last live key of a bearer provider cannot be disabled (B1) — the guard in
/// `provider_keys::toggle_key` turns that into a 400 with an actionable message
/// instead of a trigger abort.
async fn toggle_key(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path((id, key_id)): Path<(i64, i64)>,
    Form(form): Form<IdForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let row = load_provider(&state, id).await?;
    match crate::admin::provider_keys::toggle_key(&state, &row, key_id).await {
        Ok(()) => {
            let row = load_provider(&state, row.id).await?;
            let notice = key_flash_code("key_toggled");
            KeysTemplate::answer(&state, &session, &row, String::new(), notice).await
        }
        Err(AdminError::BadRequest(message)) => {
            key_page_error(&state, &session, &row, message).await
        }
        Err(AdminError::NotFound(message)) => key_page_error(&state, &session, &row, message).await,
        Err(other) => Err(other),
    }
}

/// `POST /providers/{id}/keys/{key_id}/move` — the ↑/↓ buttons.
async fn move_key(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path((id, key_id)): Path<(i64, i64)>,
    Form(form): Form<MoveKeyForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let row = load_provider(&state, id).await?;
    // Only ±1 is accepted: the buttons cannot express a bigger jump, and a
    // hand-written delta would let one POST scatter the pool order.
    let delta = match form.delta.trim() {
        "-1" | "up" => -1,
        "1" | "down" => 1,
        _ => {
            return Err(AdminError::BadRequest(
                "Chỉ hỗ trợ dịch một bậc (delta = -1 hoặc 1).".to_string(),
            ))
        }
    };
    crate::admin::provider_keys::move_key(&state, row.id, key_id, delta).await?;
    let row = load_provider(&state, row.id).await?;
    let notice = key_flash_code("key_moved");
    KeysTemplate::answer(&state, &session, &row, String::new(), notice).await
}

/// `POST /providers/{id}/keys/{key_id}/archive` — the "Xoá" button.
///
/// Archive, not `DELETE`: `usage_log.provider_key_id` keeps pointing at the row
/// that earned the cost, and the last live key of a bearer provider is refused.
async fn archive_key(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path((id, key_id)): Path<(i64, i64)>,
    Form(form): Form<IdForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let row = load_provider(&state, id).await?;
    match crate::admin::provider_keys::archive_key(&state, &row, key_id).await {
        Ok(()) => {
            let row = load_provider(&state, row.id).await?;
            let notice = key_flash_code("key_archived");
            KeysTemplate::answer(&state, &session, &row, String::new(), notice).await
        }
        Err(AdminError::BadRequest(message)) => {
            key_page_error(&state, &session, &row, message).await
        }
        Err(AdminError::NotFound(message)) => key_page_error(&state, &session, &row, message).await,
        Err(other) => Err(other),
    }
}

/// `POST /providers/{id}/keys/{key_id}/test` — probe with **this** key.
///
/// Same two-request protocol as [`probe_upstream`] (anonymous then authenticated),
/// because OpenRouter-style `/models` answers 200 without credentials; the point of
/// the per-key button is to tell a dead key from a live one, so both statuses are
/// reported. The key is never part of the response.
async fn test_key(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path((id, key_id)): Path<(i64, i64)>,
    Form(form): Form<IdForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let row = load_provider(&state, id).await?;
    let key = crate::admin::provider_keys::load_key(&state, row.id, key_id).await?;
    if key.archived_at.is_some() {
        return Err(AdminError::BadRequest(
            "Key này đã bị archive — không test được.".to_string(),
        ));
    }

    let started = Instant::now();
    let report = probe_one_key(&state, &row, &key).await;
    let elapsed_ms = started.elapsed().as_millis();

    tracing::info!(
        provider_id = row.id,
        key_id = key.id,
        result = report.outcome.as_str(),
        elapsed_ms = elapsed_ms as u64,
        "provider key probe"
    );

    let (class, label) = match report.outcome {
        ProbeOutcome::Ok => ("badge text-bg-success", "key hoạt động"),
        ProbeOutcome::Unauthorized => ("badge text-bg-danger", "upstream từ chối key này"),
        ProbeOutcome::Unreachable => ("badge text-bg-danger", "không tới được upstream"),
        ProbeOutcome::Timeout => ("badge text-bg-danger", "upstream không phản hồi kịp"),
    };
    let mut html = format!(
        "<span class=\"{class}\" data-result=\"{result}\">{label} · {detail} · {elapsed_ms} ms</span>",
        result = report.outcome.as_str(),
        detail = report.detail,
    );
    if !report.warning().is_empty() {
        html.push_str(&format!(
            "<div class=\"small text-body-secondary\" data-warning=\"public-models\">{}</div>",
            report.warning()
        ));
    }

    let mut response = Html(html).into_response();
    if let Ok(value) = axum::http::HeaderValue::from_str(report.outcome.as_str()) {
        response
            .headers_mut()
            .insert("x-provider-test-result", value);
    }
    Ok(response)
}

/// Probe `/models` with one specific pool key.
///
/// A key of a keyless provider cannot exist (B1), so this is only reached for a
/// bearer provider. The anonymous request is still sent first: it is what
/// distinguishes "the key works" from "/models is public".
async fn probe_one_key(
    state: &AppState,
    row: &ProviderRow,
    key: &crate::admin::provider_keys::ProviderKey,
) -> ProbeReport {
    // `load_key` does not select the ciphertext (the dashboard never needs it), so
    // read it for this one probe.
    let cipher: Option<String> =
        sqlx::query_scalar("SELECT api_key_cipher FROM provider_key WHERE id = ?1")
            .bind(key.id)
            .fetch_optional(&state.pool)
            .await
            .ok()
            .flatten();
    let Some(cipher) = cipher else {
        return ProbeReport::simple(
            ProbeOutcome::Unreachable,
            "không đọc được key đã lưu".to_string(),
        );
    };
    let secret = match crate::admin::provider_keys::open_key(state, &row.uid, key, &cipher) {
        Ok(secret) => secret,
        Err(message) => return ProbeReport::simple(ProbeOutcome::Unreachable, message),
    };

    let headers = match decrypt_headers(state, row) {
        Ok(headers) => headers,
        Err(detail) => return ProbeReport::simple(ProbeOutcome::Unreachable, detail),
    };

    let send = |bearer: Option<String>| {
        let headers = headers.clone();
        let url = row_models_url(row);
        async move {
            let mut request = state.http.get(url).timeout(PROBE_TIMEOUT);
            if let Some(key) = bearer {
                request = request.bearer_auth(key);
            }
            for (name, value) in headers {
                if let (Ok(name), Ok(value)) = (
                    axum::http::HeaderName::try_from(name.as_str()),
                    axum::http::HeaderValue::from_str(&value),
                ) {
                    request = request.header(name, value);
                }
            }
            request.send().await
        }
    };

    let anonymous_status = match send(None).await {
        Ok(response) => response.status().as_u16(),
        Err(err) => {
            tracing::warn!(provider_id = row.id, key_id = key.id, error = %err, "key probe failed");
            return ProbeReport::simple(transport_outcome(&err), describe_transport_error(&err));
        }
    };
    let authenticated_status = match send(Some(secret)).await {
        Ok(response) => response.status().as_u16(),
        Err(err) => {
            tracing::warn!(provider_id = row.id, key_id = key.id, error = %err, "key probe failed");
            return ProbeReport::simple(transport_outcome(&err), describe_transport_error(&err));
        }
    };

    let outcome = classify_probe(authenticated_status);
    ProbeReport {
        outcome,
        detail: format!("HTTP {authenticated_status} (không auth: {anonymous_status})"),
        public_models: outcome == ProbeOutcome::Ok && (200..=299).contains(&anonymous_status),
    }
}

// ---------------------------------------------------------------------------
// HYP-429/T2 — dialog con "Models": model đang active của một provider
// ---------------------------------------------------------------------------

/// Một hàng model active như dialog in ra. Không có cột nào của `provider_key`
/// hay `provider.api_key_*` ở đây, nên markup không thể lộ secret.
struct ActiveModelRow {
    id: i64,
    display_name: String,
    upstream_model: String,
    enabled: bool,
}

/// Một option của dropdown "model của provider".
struct ActiveModelOption {
    id: String,
    /// `id — tên · ngữ cảnh · giá vào`, dựng sẵn ở Rust để template không format số.
    label: String,
    /// Đã active rồi ⇒ khoá option (server vẫn chặn trùng ở tầng dưới).
    taken: bool,
    selected: bool,
}

/// Trạng thái form Add khi dialog trả nó (mở lần đầu hoặc sau lỗi).
struct ActiveModelFormState {
    display_name: String,
    upstream_model: String,
    error: String,
    /// `false` ⇒ không có dropdown dùng được: form chuyển sang nhập tay.
    catalogue_ok: bool,
    catalogue_detail: String,
    catalogue_notice: String,
    catalogue_hint: String,
    options: Vec<ActiveModelOption>,
}

/// Kết quả dựng dropdown: `usable` chọn nhánh template, ba chuỗi còn lại là để
/// nói rõ cho operator vì sao (QA HYP-431 D1: 200 mà rỗng cũng không được kẹt).
struct ActiveModelCatalogue {
    usable: bool,
    detail: String,
    notice: String,
    hint: String,
    options: Vec<ActiveModelOption>,
}

/// Fragment `providers/active_models.html` — **cả** dialog con, kèm form Add khi
/// `form_open`. Trường `form_*` phẳng vì `active_models_form.html` được
/// `{% include %}` vào đây (askama resolve file include theo context của
/// template cha), giống hệt cách `dialog.html` include `keys.html`.
#[derive(Template)]
#[template(path = "providers/active_models.html")]
struct ActiveModelsTemplate {
    base: Base,
    provider_id: i64,
    display_name: String,
    catalogue_url: String,
    models: Vec<ActiveModelRow>,
    model_count: usize,
    error: String,
    notice: String,
    form_open: bool,
    form_error: String,
    form_display_name: String,
    form_upstream_model: String,
    form_catalogue_ok: bool,
    form_catalogue_detail: String,
    form_catalogue_notice: String,
    form_catalogue_hint: String,
    form_options: Vec<ActiveModelOption>,
}

/// Form của `POST /providers/{id}/active-models/dialog`.
#[derive(Debug, Default, Deserialize)]
struct NewActiveModelForm {
    #[serde(rename = "_csrf", default)]
    csrf: String,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    upstream_model: String,
}

/// Lời nhắc cho operator, lấy từ `ModelError` mà không lộ chi tiết nội bộ.
fn active_model_error_message(err: &crate::admin::provider_active_models::ModelError) -> String {
    use crate::admin::provider_active_models::ModelError as E;
    match err {
        E::BadRequest(m) | E::Forbidden(m) | E::NotFound(m) | E::Conflict(m) => m.clone(),
        E::Internal(detail) => {
            tracing::error!(error = %detail, "provider active-model dialog action failed");
            "Lỗi hệ thống khi xử lý yêu cầu — chi tiết đã ghi vào log máy chủ.".to_string()
        }
    }
}

/// Dựng dropdown từ `GET {base_url}/models` của upstream (catalogue HYP-400).
///
/// Quyết định kỹ thuật của T2: **không** dựng bảng model thứ hai trong DB. Đổi
/// lại, provider không trả được `/models` thì dropdown rỗng — khi đó form phải
/// nói rõ lý do và cho nhập tay `upstream_model`.
///
/// QA HYP-431 (D1): "không trả được" **không** chỉ là non-2xx. Upstream trả
/// `200 {"data": []}` — hoặc chỉ có model không dùng được cho chat (bị
/// `supports_chat` loại) — thì `outcome` vẫn là `Ok` nhưng dropdown rỗng, và
/// `<select required>` không có option nào chọn được là **ngõ cụt**. Vì vậy
/// `usable` là `fetch ok && !options.is_empty()`; cả hai nhánh đều dẫn tới ô
/// nhập tay, chỉ khác câu giải thích.
async fn active_model_options(
    state: &AppState,
    row: &ProviderRow,
    active: &[crate::admin::provider_active_models::ProviderModel],
    selected: &str,
) -> ActiveModelCatalogue {
    let report = fetch_models(state, row, false).await;
    let fetched = matches!(report.outcome, ProbeOutcome::Ok);
    let options: Vec<ActiveModelOption> = report
        .catalogue
        .all
        .iter()
        .map(|info| ActiveModelOption {
            id: info.id.clone(),
            label: active_model_option_label(info),
            taken: active.iter().any(|m| m.upstream_model == info.id),
            selected: info.id == selected,
        })
        .collect();

    if !fetched {
        return ActiveModelCatalogue {
            usable: false,
            detail: format!("{} · {}", report.outcome.as_str(), report.detail),
            notice: "Provider không trả được danh sách model — nhập tay id model upstream bên dưới."
                .to_string(),
            hint: "Kiểm tra key/base URL của provider rồi thử lại; model nhập tay vẫn được lưu như bình thường."
                .to_string(),
            options,
        };
    }
    if options.is_empty() {
        return ActiveModelCatalogue {
            usable: false,
            detail: format!(
                "GET {} trả 200 nhưng 0 model chat dùng được",
                row_models_url(row)
            ),
            notice: "Provider trả về danh sách model rỗng — nhập tay id model upstream bên dưới."
                .to_string(),
            hint: "Upstream trả lời bình thường nhưng không có model nào dùng được cho chat; model nhập tay vẫn được lưu như bình thường."
                .to_string(),
            options,
        };
    }
    ActiveModelCatalogue {
        usable: true,
        detail: report.detail.clone(),
        notice: String::new(),
        hint: String::new(),
        options,
    }
}

/// Một dòng option: id là thứ gửi upstream, phần còn lại là ngữ cảnh để chọn.
fn active_model_option_label(info: &crate::admin::provider_models::ModelInfo) -> String {
    let mut label = info.id.clone();
    if !info.name.is_empty() && info.name != info.id {
        label.push_str(&format!(" — {}", info.name));
    }
    if !info.context.is_empty() {
        label.push_str(&format!(" · ctx {}", info.context));
    }
    label.push_str(&format!(
        " · in {} / out {}",
        crate::admin::provider_models::price_cell(info.price_in, info.variable),
        crate::admin::provider_models::price_cell(info.price_out, info.variable),
    ));
    if info.free {
        label.push_str(" · free");
    }
    label
}

/// Render lại **cả** dialog Models từ DB (không bao giờ patch markup ở JS).
async fn active_models_answer(
    state: &AppState,
    session: &AdminSession,
    row: &ProviderRow,
    error: String,
    notice: String,
    form: Option<ActiveModelFormState>,
) -> Result<Response, AdminError> {
    let base = Base::load(state, session, Nav::Providers, view::Flash::NONE).await;
    let stored = crate::admin::provider_active_models::list_models(state, row.id, false).await?;
    let models: Vec<ActiveModelRow> = stored
        .iter()
        .map(|m| ActiveModelRow {
            id: m.id,
            display_name: m.display_name.clone(),
            upstream_model: m.upstream_model.clone(),
            enabled: m.enabled(),
        })
        .collect();
    let (
        form_open,
        form_error,
        form_display_name,
        form_upstream_model,
        ok,
        detail,
        cat_notice,
        cat_hint,
        options,
    ) = match form {
        Some(form) => (
            true,
            form.error,
            form.display_name,
            form.upstream_model,
            form.catalogue_ok,
            form.catalogue_detail,
            form.catalogue_notice,
            form.catalogue_hint,
            form.options,
        ),
        None => (
            false,
            String::new(),
            String::new(),
            String::new(),
            false,
            String::new(),
            String::new(),
            String::new(),
            Vec::new(),
        ),
    };
    let template = ActiveModelsTemplate {
        base,
        provider_id: row.id,
        display_name: row.display_name.clone(),
        catalogue_url: row_models_url(row),
        model_count: models.len(),
        models,
        error,
        notice,
        form_open,
        form_error,
        form_display_name,
        form_upstream_model,
        form_catalogue_ok: ok,
        form_catalogue_detail: detail,
        form_catalogue_notice: cat_notice,
        form_catalogue_hint: cat_hint,
        form_options: options,
    };
    // Luôn 200: htmx không swap câu trả lời khác 2xx, nên lỗi đi trong chính
    // fragment (cùng hợp đồng với grid và key card).
    Ok(htmx_fragment(template.render()?))
}

/// `GET /providers/{id}/active-models/dialog` — danh sách model active; `?form=1`
/// mở thêm dialog con Add.
async fn active_models_dialog(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AdminError> {
    // Provider không tồn tại / đã archive ⇒ 404 (P1 của T1), không phải "rỗng".
    let row = load_provider(&state, id).await?;
    let want_form = query
        .get("form")
        .map(|value| matches!(value.trim(), "1" | "true" | "on" | "yes"))
        .unwrap_or(false);

    let form = if want_form {
        let active =
            crate::admin::provider_active_models::list_models(&state, row.id, false).await?;
        let catalogue = active_model_options(&state, &row, &active, "").await;
        Some(ActiveModelFormState {
            display_name: String::new(),
            upstream_model: String::new(),
            error: String::new(),
            catalogue_ok: catalogue.usable,
            catalogue_detail: catalogue.detail,
            catalogue_notice: catalogue.notice,
            catalogue_hint: catalogue.hint,
            options: catalogue.options,
        })
    } else {
        None
    };

    active_models_answer(&state, &session, &row, String::new(), String::new(), form).await
}

/// `POST /providers/{id}/active-models/dialog` — thêm một model active.
async fn active_models_add(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path(id): Path<i64>,
    Form(form): Form<NewActiveModelForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let row = load_provider(&state, id).await?;

    let input = match crate::admin::provider_active_models::validate_new_model(
        &form.display_name,
        &form.upstream_model,
    ) {
        Ok(input) => input,
        Err(message) => {
            return active_models_add_failed(&state, &session, &row, &form, message).await;
        }
    };

    match crate::admin::provider_active_models::add_model(&state, row.id, &input).await {
        Ok(model) => {
            let notice = format!(
                "Đã active model '{}' ({}) cho provider này.",
                model.display_name, model.upstream_model
            );
            active_models_answer(&state, &session, &row, String::new(), notice, None).await
        }
        Err(err) => {
            let message = active_model_error_message(&err);
            active_models_add_failed(&state, &session, &row, &form, message).await
        }
    }
}

/// Add thất bại: trả lại dialog Models **kèm** form Add còn nguyên dữ liệu admin
/// vừa nhập và lý do, thay vì mất trắng form.
async fn active_models_add_failed(
    state: &AppState,
    session: &AdminSession,
    row: &ProviderRow,
    form: &NewActiveModelForm,
    message: String,
) -> Result<Response, AdminError> {
    let active = crate::admin::provider_active_models::list_models(state, row.id, false).await?;
    let catalogue = active_model_options(state, row, &active, form.upstream_model.trim()).await;
    active_models_answer(
        state,
        session,
        row,
        String::new(),
        String::new(),
        Some(ActiveModelFormState {
            display_name: form.display_name.clone(),
            upstream_model: form.upstream_model.clone(),
            error: message,
            catalogue_ok: catalogue.usable,
            catalogue_detail: catalogue.detail,
            catalogue_notice: catalogue.notice,
            catalogue_hint: catalogue.hint,
            options: catalogue.options,
        }),
    )
    .await
}

/// `POST /providers/{id}/active-models/dialog/{model_id}/toggle`
async fn active_models_toggle(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path((id, model_id)): Path<(i64, i64)>,
    Form(form): Form<IdForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let row = load_provider(&state, id).await?;
    match crate::admin::provider_active_models::toggle_model(&state, row.id, model_id).await {
        Ok(model) => {
            let notice = if model.enabled() {
                format!("Đã bật lại model '{}'.", model.display_name)
            } else {
                format!("Đã tắt model '{}'.", model.display_name)
            };
            active_models_answer(&state, &session, &row, String::new(), notice, None).await
        }
        Err(err) => {
            let message = active_model_error_message(&err);
            active_models_answer(&state, &session, &row, message, String::new(), None).await
        }
    }
}

/// `POST /providers/{id}/active-models/dialog/{model_id}/archive` — gỡ một model.
async fn active_models_archive(
    State(state): State<AppState>,
    Extension(session): Extension<AdminSession>,
    Path((id, model_id)): Path<(i64, i64)>,
    Form(form): Form<IdForm>,
) -> Result<Response, AdminError> {
    session.verify_csrf(&form.csrf)?;
    let row = load_provider(&state, id).await?;
    match crate::admin::provider_active_models::archive_model(&state, row.id, model_id).await {
        Ok(model) => {
            let notice = format!(
                "Đã gỡ model '{}' khỏi danh sách active. Alias đang trỏ vào nó vẫn phục vụ.",
                model.display_name
            );
            active_models_answer(&state, &session, &row, String::new(), notice, None).await
        }
        Err(err) => {
            let message = active_model_error_message(&err);
            active_models_answer(&state, &session, &row, message, String::new(), None).await
        }
    }
}

// HYP-434 — read-only upstream quota (`GET /providers/{id}/quota`)
// ---------------------------------------------------------------------------

static BALANCE_ADAPTER: provider_quota::balance::Adapter = provider_quota::balance::Adapter;
static KEY_USAGE_ADAPTER: provider_quota::key_usage::Adapter = provider_quota::key_usage::Adapter;
static ALPHA_BILLING_ADAPTER: provider_quota::alpha_billing::Adapter =
    provider_quota::alpha_billing::Adapter;
static GO_USAGE_ADAPTER: provider_quota::go_usage::Adapter = provider_quota::go_usage::Adapter;

/// Shown when no adapter knows this upstream. A provider without a quota adapter
/// is a normal state, not an error: the fragment says so instead of rendering an
/// empty card or crashing.
const NO_ADAPTER_MESSAGE: &str =
    "Provider này chưa có adapter đọc quota — upstream không công bố quota qua API key.";

/// Which adapter reads this provider's quota.
///
/// The preset identity comes first (a row created from a preset card), then the
/// host of `base_url` (a hand-written row pointing at the same upstream). Adding
/// a new upstream is one adapter module plus one line here — the fragment itself
/// never branches on a provider name.
pub fn quota_adapter_for(row: &ProviderRow) -> Option<&'static dyn QuotaAdapter> {
    if let Some(slug) = row_preset(row) {
        match slug {
            "deepseek" => return Some(&BALANCE_ADAPTER),
            "openrouter" => return Some(&KEY_USAGE_ADAPTER),
            "commandcode" => return Some(&ALPHA_BILLING_ADAPTER),
            "opencode-go" => return Some(&GO_USAGE_ADAPTER),
            _ => {}
        }
    }

    let host = reqwest::Url::parse(row.base_url.trim())
        .ok()
        .and_then(|url| url.host_str().map(|host| host.to_ascii_lowercase()));
    match host.as_deref() {
        Some(host) if host == "api.deepseek.com" || host.ends_with(".deepseek.com") => {
            Some(&BALANCE_ADAPTER)
        }
        Some(host) if host == "openrouter.ai" || host.ends_with(".openrouter.ai") => {
            Some(&KEY_USAGE_ADAPTER)
        }
        Some(host) if host == "api.commandcode.ai" || host.ends_with(".commandcode.ai") => {
            Some(&ALPHA_BILLING_ADAPTER)
        }
        Some(host) if host == "opencode.ai" || host.ends_with(".opencode.ai") => {
            Some(&GO_USAGE_ADAPTER)
        }
        _ => None,
    }
}

/// The fragment (`providers/quota.html`). Generic by construction: it renders
/// `blocks`, and a block is a title + status + message + metrics. No provider
/// name, no secret, no ciphertext — a key is identified by its label and its
/// last four characters only.
#[derive(Template)]
#[template(path = "providers/quota.html")]
struct QuotaTemplate {
    provider_name: String,
    display_name: String,
    adapter_id: String,
    evidence: String,
    key_count: usize,
    blocks: Vec<QuotaBlock>,
}

/// Provider-level block: which adapter answers for this upstream, at what
/// evidence level, and how many live keys it can read with.
fn provider_block(
    row: &ProviderRow,
    adapter: Option<&'static dyn QuotaAdapter>,
    live_keys: usize,
) -> QuotaBlock {
    let (status, message) = match adapter {
        None => ("unsupported", NO_ADAPTER_MESSAGE.to_string()),
        Some(adapter) if !adapter.usable_with_api_key() => {
            ("unsupported", adapter.unsupported_reason())
        }
        Some(_) if live_keys == 0 => (
            "unsupported",
            "Provider chưa có key khả dụng — chưa có credential để đọc quota.".to_string(),
        ),
        Some(adapter) => (
            "available",
            format!(
                "Quota được đọc theo từng key trong pool (adapter `{}`, bằng chứng: {}).",
                adapter.id(),
                adapter.evidence()
            ),
        ),
    };

    QuotaBlock {
        scope: "provider",
        title: format!("Provider · {}", row.display_name),
        status,
        message,
        metrics: Vec::new(),
    }
}

/// Read one pool key's quota. The plaintext key exists only as a local of this
/// call and is never logged, cached or rendered.
async fn read_key_quota(
    state: &AppState,
    row: &ProviderRow,
    adapter: &'static dyn QuotaAdapter,
    key: &crate::admin::provider_keys::ProviderKey,
) -> QuotaOutcome {
    if !adapter.usable_with_api_key() {
        // Known in advance: no upstream call, no fabricated numbers.
        return QuotaOutcome::Unsupported(adapter.unsupported_reason());
    }

    let cipher: Option<String> = match sqlx::query_scalar(
        "SELECT api_key_cipher FROM provider_key WHERE id = ?1 AND provider_id = ?2",
    )
    .bind(key.id)
    .bind(row.id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(cipher) => cipher,
        Err(err) => {
            tracing::error!(
                provider_id = row.id,
                key_id = key.id,
                error = %err,
                "cannot read the stored provider key for the quota read"
            );
            return QuotaOutcome::Failed("Không đọc được key đã lưu của provider.".to_string());
        }
    };
    let Some(cipher) = cipher else {
        return QuotaOutcome::Failed("Không đọc được key đã lưu của provider.".to_string());
    };

    let plaintext = match crate::admin::provider_keys::open_cipher(
        state,
        key.id,
        &row.uid,
        &key.uid,
        &key.aad_kind,
        &cipher,
    ) {
        Ok(plaintext) => plaintext,
        Err(message) => return QuotaOutcome::Failed(message),
    };

    let cache_key = format!("{}|{}", row.uid, key.uid);
    provider_quota::fetch(adapter, &state.http, &row.base_url, &plaintext, &cache_key).await
}

/// `GET /providers/{id}/quota` — admin-gated, read-only, always `200` for a
/// provider that exists.
///
/// Every failure mode (no adapter, no key, 401/403/404/5xx, timeout, body sai
/// định dạng) becomes a **displayable state inside the fragment**, never a 5xx:
/// a quota dialog must not be able to take the dashboard down.
async fn quota_fragment(
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Response, AdminError> {
    let row = load_provider(&state, id).await?;
    let adapter = quota_adapter_for(&row);

    let keys = crate::admin::provider_keys::list_keys(&state, row.id, false).await?;
    let live: Vec<_> = keys.into_iter().filter(|key| key.enabled()).collect();

    let mut blocks = Vec::with_capacity(live.len() + 1);
    blocks.push(provider_block(&row, adapter, live.len()));
    for key in &live {
        let outcome = match adapter {
            None => QuotaOutcome::Unsupported(NO_ADAPTER_MESSAGE.to_string()),
            Some(adapter) => read_key_quota(&state, &row, adapter, key).await,
        };
        blocks.push(QuotaBlock::new(
            "key",
            format!("Key {} · {}", key.label, key.masked()),
            &outcome,
        ));
    }

    let template = QuotaTemplate {
        provider_name: row.name.clone(),
        display_name: row.display_name.clone(),
        adapter_id: adapter
            .map(|adapter| adapter.id())
            .unwrap_or("none")
            .to_string(),
        evidence: adapter
            .map(|adapter| adapter.evidence())
            .unwrap_or("no adapter")
            .to_string(),
        key_count: live.len(),
        blocks,
    };
    Ok(Html(template.render()?).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(name: &str, base_url: &str) -> ProviderForm {
        ProviderForm {
            csrf: "csrf".into(),
            name: name.into(),
            display_name: "Test provider".into(),
            base_url: base_url.into(),
            api_key: "  sk-upstream-test-key-1234  ".into(),
            extra_headers: String::new(),
            remove_key: String::new(),
            preset: String::new(),
            intent: String::new(),
            key_strategy: String::new(),
            key_sticky_limit: String::new(),
            capabilities_posted: "1".into(),
            supports_llm: "1".into(),
            supports_decision: String::new(),
        }
    }

    #[test]
    fn capability_is_at_least_one_plane_and_never_invented() {
        assert_eq!(
            Capabilities::parse("1", "").unwrap(),
            Capabilities::LLM_ONLY
        );
        assert_eq!(
            Capabilities::parse("", "1").unwrap(),
            Capabilities::DECISION_ONLY
        );
        assert_eq!(Capabilities::parse("1", "1").unwrap(), Capabilities::BOTH);
        // `on`/`true` are accepted because that is what a checkbox posts when it
        // has no explicit `value`.
        assert_eq!(
            Capabilities::parse("on", "true").unwrap(),
            Capabilities::BOTH
        );
        // Neither is refused, with the message the form shows.
        assert!(Capabilities::parse("", "").is_err());
        assert!(Capabilities::parse("0", "0").is_err());

        // A body that predates `0005` carries no `capabilities_posted` marker:
        // that is `None`, so the caller keeps the stored capability instead of
        // silently narrowing it.
        assert_eq!(Capabilities::parse_opt("", "", "").unwrap(), None);
        assert_eq!(
            Capabilities::parse_opt("", "1", "1").unwrap(),
            None,
            "the values alone are not an answer without the marker"
        );
        assert_eq!(
            Capabilities::parse_opt("1", "1", "").unwrap(),
            Some(Capabilities::LLM_ONLY)
        );
        assert!(
            Capabilities::parse_opt("1", "", "").is_err(),
            "the marker makes it a real answer, so both-off is the form error"
        );

        assert_eq!(Capabilities::LLM_ONLY.label(), "LLM");
        assert_eq!(Capabilities::DECISION_ONLY.label(), "Decision");
        assert_eq!(Capabilities::BOTH.label(), "LLM + Decision");
        assert_eq!(Capabilities::LLM_ONLY.slug(), "llm");
        assert_eq!(Capabilities::DECISION_ONLY.slug(), "decision");
        assert_eq!(Capabilities::BOTH.slug(), "llm+decision");

        // The plane strings are the same as `model_alias.plane` on purpose.
        assert!(Capabilities::LLM_ONLY.supports("llm"));
        assert!(!Capabilities::LLM_ONLY.supports("decision"));
        assert!(Capabilities::from_row(0, 1).supports("decision"));
    }

    /// The provider form always posts both capability fields (a hidden `0` plus
    /// the checkbox), so an old POST body is the only way to reach the fallback —
    /// and the fallback must come from the caller, never from a hard-coded value.
    #[test]
    fn a_body_without_capability_fields_keeps_the_callers_capability() {
        let mut f = form("verathos", "https://api.verathos.ai");
        f.capabilities_posted = String::new();
        f.supports_llm = String::new();
        f.supports_decision = String::new();
        let input = validate_provider(&f, false, Capabilities::DECISION_ONLY).unwrap();
        assert_eq!(input.capabilities, Capabilities::DECISION_ONLY);

        // Anything the body *did* post wins over the fallback.
        f.capabilities_posted = "1".into();
        f.supports_llm = "1".into();
        f.supports_decision = "1".into();
        let input = validate_provider(&f, false, Capabilities::DECISION_ONLY).unwrap();
        assert_eq!(input.capabilities, Capabilities::BOTH);

        // And "both off" is still an error rather than a fallback.
        f.supports_llm = "0".into();
        f.supports_decision = "0".into();
        assert!(validate_provider(&f, false, Capabilities::LLM_ONLY).is_err());
    }

    /// The `base_url` of a preset must be the URL the router actually *calls*, not a
    /// host. Asserting the literal string is not enough — that is what let a bare
    /// `https://api.verathos.ai` through while every consumer appended `/models` onto
    /// it and got a 404. So assert the derived URL too, and assert it for **every**
    /// preset: the rule is the repo convention, not one provider's quirk.
    #[test]
    fn a_presets_base_url_carries_its_version_prefix_so_derived_urls_are_real() {
        let verathos = preset_by_slug("verathos");
        assert_eq!(verathos.base_url, "https://api.verathos.ai/v1");
        assert_eq!(
            verathos.models_url(),
            "https://api.verathos.ai/v1/models",
            "the model-suggestion panel and the probe both GET exactly this"
        );

        // Every preset's catalogue URL ends in `/models` on a versioned path, and no
        // preset leaves a bare host there. `ollama` is the one local exception in
        // scheme only: it still carries `/v1`.
        for preset in PRESETS.iter() {
            let url = preset.models_url();
            assert!(
                url.ends_with("/models"),
                "{}: catalogue URL must end in /models, got {url}",
                preset.slug
            );
            let path = url
                .trim_start_matches("https://")
                .trim_start_matches("http://");
            let path = path.split_once('/').map(|(_, rest)| rest).unwrap_or("");
            assert!(
                path.starts_with("v1/")
                    || path.starts_with("api/v1/")
                    || path.starts_with("provider/v1/")
                    // HYP-441: OpenCode Go's catalogue is `inference/go/v1/models`
                    // while its chat base_url is `inference/go/openai/v1`.
                    || path.starts_with("inference/go/v1/"),
                "{}: base_url must carry its version prefix, got {url}",
                preset.slug
            );
        }
    }

    #[test]
    fn the_verathos_preset_is_decision_only() {
        let preset = preset_by_slug("verathos");
        assert_eq!(preset.slug, "verathos");
        assert_eq!(preset.auth_kind, "bearer");
        assert_eq!(preset.capabilities, Capabilities::DECISION_ONLY);
        assert!(!preset.model_hints.is_empty());
        // HYP-409: `openrouter` serves **both** planes — `/api/v1/systemone` is a
        // real POST-only route (401 behind auth, 404 for a garbage path) — but no
        // model in `/models` advertises it, so it seeds no decision model hint.
        assert_eq!(
            preset_by_slug("openrouter").capabilities,
            Capabilities::BOTH
        );
        for other in PRESETS
            .iter()
            .filter(|p| p.slug != "verathos" && p.slug != "openrouter")
        {
            assert_eq!(
                other.capabilities,
                Capabilities::LLM_ONLY,
                "{} stays LLM-only",
                other.slug
            );
        }
    }

    #[test]
    fn the_form_seed_carries_the_preset_capability() {
        let seed = FormSeed::from_preset(preset_by_slug("verathos"), None);
        assert_eq!(seed.capabilities, Capabilities::DECISION_ONLY);
        // HYP-409: the OpenRouter form must arrive with **both** boxes ticked, so
        // an admin can save a decision alias against it without discovering the
        // toggle first.
        let seed = FormSeed::from_preset(preset_by_slug("openrouter"), None);
        assert_eq!(seed.capabilities, Capabilities::BOTH);
        let seed = FormSeed::from_preset(preset_by_slug("deepseek"), None);
        assert_eq!(seed.capabilities, Capabilities::LLM_ONLY);
        // A blank (`custom`) form starts LLM-only, the plane the router serves.
        let seed = FormSeed::blank();
        assert_eq!(seed.capabilities, Capabilities::LLM_ONLY);
    }

    #[test]
    fn slug_is_normalised_and_validated() {
        assert_eq!(validate_slug(" DeepSeek ").unwrap(), "deepseek");
        assert_eq!(validate_slug("or-2_x").unwrap(), "or-2_x");
        assert!(validate_slug("").is_err());
        assert!(validate_slug("bad slug").is_err());
        assert!(validate_slug("-leading").is_err());
        assert!(validate_slug(&"a".repeat(41)).is_err());
        assert!(validate_slug("có-dấu").is_err());
    }

    /// T2.13 / `docs/providers.md §3.1`: `http://` is fine for loopback,
    /// `host.docker.internal` and RFC1918 literals; a public host needs https
    /// unless `ROUTER_ALLOW_INSECURE_UPSTREAM=1`.
    #[test]
    fn base_url_follows_the_documented_http_rules() {
        // Row 1: https, trailing slash normalised away.
        assert_eq!(
            validate_base_url("https://api.deepseek.com/v1/", false).unwrap(),
            "https://api.deepseek.com/v1"
        );

        // Rows 2-7: plain http to a local address, **without** the env switch.
        for allowed in [
            "http://localhost:11434/v1",
            "http://127.0.0.1:11434/v1",
            "http://[::1]:11434/v1",
            "http://host.docker.internal:11434/v1",
            "http://10.0.0.5:8000/v1",
            "http://192.168.1.9:8000/v1",
            "http://172.16.4.2:8000/v1",
        ] {
            assert_eq!(
                validate_base_url(allowed, false).unwrap(),
                allowed,
                "{allowed} must be allowed without ROUTER_ALLOW_INSECURE_UPSTREAM"
            );
        }

        // Row 8: a public host over http needs the switch, and the message has
        // to name it — that is the only hint the admin gets.
        let err = validate_base_url("http://api.example.com/v1", false).unwrap_err();
        assert!(
            err.contains("ROUTER_ALLOW_INSECURE_UPSTREAM"),
            "the message must name the env var: {err}"
        );
        assert_eq!(
            validate_base_url("http://api.example.com/v1", true).unwrap(),
            "http://api.example.com/v1"
        );

        // Row 9: a *name* that merely resolves to a private address stays
        // refused — validation never resolves DNS.
        assert!(validate_base_url("http://10.0.0.5.example.com/v1", false).is_err());

        // Row 10: `*.localhost` is allowed — RFC 6761 §6.3 makes the whole zone
        // special-use (always loopback, never delegatable), so a name under it is
        // as local as `localhost` itself (`docs/providers.md` §4.2).
        for allowed in ["http://api.localhost/v1", "http://evil.localhost/v1"] {
            assert_eq!(
                validate_base_url(allowed, false).unwrap(),
                allowed,
                "{allowed} is inside the RFC 6761 .localhost zone"
            );
        }
        // ... but no *other* suffix is opened up: only `host.docker.internal`
        // exactly, and a lookalike domain stays refused.
        for refused in [
            "http://host.docker.internal.evil.test/v1",
            "http://localhost.evil.com/v1",
            "http://notlocalhost/v1",
            "http://local.host/v1",
        ] {
            assert!(
                validate_base_url(refused, false).is_err(),
                "{refused} must not pass as a local name"
            );
        }

        // Row 11-13: wrong scheme, query/fragment.
        assert!(validate_base_url("ftp://example.com", true).is_err());
        assert!(validate_base_url("https://example.com/v1?x=1", false).is_err());
        assert!(validate_base_url("https://example.com/v1#frag", false).is_err());

        // Degenerate input never panics.
        assert!(validate_base_url("not a url", true).is_err());
        assert!(validate_base_url("  ", true).is_err());
        assert!(validate_base_url("http://", true).is_err());
    }

    /// The private-address classifier is what lets Ollama work out of the box,
    /// so its edges are worth pinning down.
    #[test]
    fn local_host_detection_matches_the_documented_allowlist() {
        let local = |raw: &str| is_local_upstream_host(&reqwest::Url::parse(raw).unwrap());

        for yes in [
            "http://localhost:1/v1",
            // RFC 6761 §6.3: the whole `.localhost` zone is special-use.
            "http://api.localhost/v1",
            "http://deep.nested.localhost/v1",
            "http://host.docker.internal:11434/v1",
            "http://127.0.0.1/v1",
            "http://127.1.2.3/v1",
            "http://10.255.255.254/v1",
            "http://172.16.0.1/v1",
            "http://172.31.255.254/v1",
            "http://192.168.0.1/v1",
            "http://169.254.1.1/v1",
            "http://100.100.1.1/v1",
            "http://[::1]/v1",
            "http://[fc00::1]/v1",
            "http://[fe80::1]/v1",
            "http://[::ffff:127.0.0.1]/v1",
        ] {
            assert!(local(yes), "{yes} must count as local");
        }

        for no in [
            "http://api.example.com/v1",
            "http://172.15.0.1/v1",
            "http://172.32.0.1/v1",
            "http://8.8.8.8/v1",
            "http://100.200.1.1/v1",
            "http://[2001:db8::1]/v1",
            // Only the literal `host.docker.internal`, not a lookalike.
            "http://host.docker.internal.evil.test/v1",
        ] {
            assert!(!local(no), "{no} must not count as local");
        }
    }

    /// The T2.14 decision table, as a pure function of the two statuses. The
    /// point of two requests is that `(200, 200)` and `(401, 200)` are both
    /// "reachable" but only the second proves the key works.
    #[test]
    fn the_two_request_probe_distinguishes_public_models() {
        // (anonymous status, authenticated status) -> (outcome, warns that the
        // key is unverified).
        struct Case {
            statuses: (Option<u16>, u16),
            expected: (ProbeOutcome, bool),
        }
        let cases: &[Case] = &[
            // Endpoint gated, key accepted: the strongest signal available
            // without spending money on a chat call.
            Case {
                statuses: (Some(401), 200),
                expected: (ProbeOutcome::Ok, false),
            },
            Case {
                statuses: (Some(403), 200),
                expected: (ProbeOutcome::Ok, false),
            },
            // OpenRouter / Command Code: 200 with no credentials, so the key is
            // simply unverified, not validated.
            Case {
                statuses: (Some(200), 200),
                expected: (ProbeOutcome::Ok, true),
            },
            // Upstream rejects the key it was just handed.
            Case {
                statuses: (Some(401), 401),
                expected: (ProbeOutcome::Unauthorized, false),
            },
            Case {
                statuses: (Some(200), 403),
                expected: (ProbeOutcome::Unauthorized, false),
            },
            // Transport weirdness on the authenticated call.
            Case {
                statuses: (Some(401), 500),
                expected: (ProbeOutcome::Unreachable, false),
            },
            Case {
                statuses: (Some(401), 408),
                expected: (ProbeOutcome::Timeout, false),
            },
            Case {
                statuses: (Some(401), 504),
                expected: (ProbeOutcome::Timeout, false),
            },
        ];
        for Case { statuses, expected } in cases {
            let (anonymous, authenticated) = *statuses;
            let expected = *expected;
            let outcome = classify_probe(authenticated);
            let public_models =
                outcome == ProbeOutcome::Ok && anonymous.is_some_and(|s| (200..=299).contains(&s));
            assert_eq!(
                (outcome, public_models),
                expected,
                "anonymous={anonymous:?} authenticated={authenticated}"
            );
        }
    }

    #[test]
    fn probe_status_classification_covers_every_documented_bucket() {
        assert_eq!(classify_probe(200), ProbeOutcome::Ok);
        assert_eq!(classify_probe(204), ProbeOutcome::Ok);
        assert_eq!(classify_probe(401), ProbeOutcome::Unauthorized);
        assert_eq!(classify_probe(403), ProbeOutcome::Unauthorized);
        assert_eq!(classify_probe(500), ProbeOutcome::Unreachable);
        assert_eq!(classify_probe(404), ProbeOutcome::Unreachable);
        // A slow upstream is its own outcome: the admin has to tell "upstream
        // dead" from "upstream slower than the probe budget".
        assert_eq!(classify_probe(408), ProbeOutcome::Timeout);
        assert_eq!(classify_probe(504), ProbeOutcome::Timeout);
    }

    #[test]
    fn only_a_public_models_endpoint_produces_the_warning() {
        let public = ProbeReport {
            outcome: ProbeOutcome::Ok,
            detail: String::new(),
            public_models: true,
        };
        assert_eq!(public.warning(), PUBLIC_MODELS_WARNING);
        for report in [
            ProbeReport::simple(ProbeOutcome::Ok, ""),
            ProbeReport::simple(ProbeOutcome::Unauthorized, ""),
            ProbeReport::simple(ProbeOutcome::Timeout, ""),
            ProbeReport::simple(ProbeOutcome::Unreachable, ""),
        ] {
            assert_eq!(report.warning(), "", "{report:?} must not warn");
        }
    }

    #[test]
    fn extra_headers_parse_and_reject_bad_input() {
        let parsed = parse_extra_headers(
            "X-Title: llm-router\n\n# comment\nHTTP-Referer: https://example.com\n",
        )
        .unwrap();
        assert_eq!(
            parsed,
            vec![
                ("X-Title".to_string(), "llm-router".to_string()),
                (
                    "HTTP-Referer".to_string(),
                    "https://example.com".to_string()
                ),
            ]
        );
        assert!(parse_extra_headers("no colon here").is_err());
        assert!(parse_extra_headers("X-Title:").is_err());
        assert!(parse_extra_headers("Authorization: Bearer x").is_err());
        assert!(parse_extra_headers("X-A: 1\nx-a: 2").is_err());
        assert!(parse_extra_headers("Bad Name: 1").is_err());
        assert!(parse_extra_headers("X-A: line\nX-B: bad\rvalue").is_err());
    }

    #[test]
    fn provider_form_trims_the_key_and_allows_empty() {
        let mut f = form("ok-provider", "https://example.com/v1");
        let input = validate_provider(&f, false, Capabilities::LLM_ONLY).unwrap();
        assert_eq!(input.api_key.as_deref(), Some("sk-upstream-test-key-1234"));

        f.name = "ollama".into();
        f.api_key = "   ".into();
        let input = validate_provider(&f, false, Capabilities::LLM_ONLY).unwrap();
        assert_eq!(input.api_key, None, "empty key must stay optional");

        f.api_key = "key\nwith-newline".into();
        assert!(validate_provider(&f, false, Capabilities::LLM_ONLY).is_err());
    }

    #[test]
    fn the_key_strategy_is_one_of_the_two_documented_values() {
        // An absent radio (hand-written POST, no JS) must land on the documented
        // default rather than an error.
        assert_eq!(validate_key_strategy("").unwrap(), "fill_first");
        assert_eq!(validate_key_strategy("  ").unwrap(), "fill_first");
        assert_eq!(validate_key_strategy("fill_first").unwrap(), "fill_first");
        assert_eq!(validate_key_strategy("round_robin").unwrap(), "round_robin");
        // The column CHECK would refuse these anyway; a 400 with a message is a
        // better answer than a raw trigger abort.
        assert!(validate_key_strategy("rr").is_err());
        assert!(validate_key_strategy("ROUND_ROBIN").is_err());
        assert!(validate_key_strategy("random").is_err());
    }

    /// HYP-441 — OpenCode Go answers chat at `/go/openai/v1` but publishes its
    /// catalogue at `/go/v1/models`; `{base_url}/models` there is a measured 404.
    /// So the preset carries its own catalogue URL, and a **stored** row resolves
    /// through it — otherwise the `opencode-go` card would show "không tới được
    /// upstream" for a healthy provider.
    #[test]
    fn the_opencode_go_catalogue_url_is_not_derived_from_its_chat_base_url() {
        let preset = preset_by_slug("opencode-go");
        assert_eq!(preset.slug, "opencode-go");
        assert_eq!(
            preset.base_url,
            "https://opencode.ai/inference/go/openai/v1"
        );
        assert_eq!(
            preset.models_url(),
            "https://opencode.ai/inference/go/v1/models"
        );
        assert_ne!(
            preset.models_url(),
            models_url(preset.base_url),
            "the chat prefix must not be reused for the catalogue"
        );

        let mut row = card_row("opencode-go", 7);
        row.base_url = preset.base_url.to_string();
        assert_eq!(row.preset_slug.as_deref(), Some("opencode-go"));
        assert_eq!(row_models_url(&row), preset.models_url());

        // A hand-written row (no preset) keeps the old convention.
        let mut custom = card_row("my-gateway", 8);
        custom.base_url = "https://gateway.internal.example/v1".to_string();
        assert_eq!(custom.preset_slug, None);
        assert_eq!(
            row_models_url(&custom),
            "https://gateway.internal.example/v1/models"
        );
    }

    #[test]
    fn the_sticky_limit_is_bounded_and_defaults_to_three() {
        assert_eq!(validate_sticky_limit("").unwrap(), 3);
        assert_eq!(validate_sticky_limit("  ").unwrap(), 3);
        assert_eq!(validate_sticky_limit("1").unwrap(), 1);
        assert_eq!(validate_sticky_limit("100").unwrap(), 100);
        assert_eq!(validate_sticky_limit(" 7 ").unwrap(), 7);
        // The column CHECK is `BETWEEN 1 AND 100`; anything else is a 400.
        assert!(validate_sticky_limit("0").is_err());
        assert!(validate_sticky_limit("101").is_err());
        assert!(validate_sticky_limit("-3").is_err());
        assert!(validate_sticky_limit("2.5").is_err());
        assert!(validate_sticky_limit("many").is_err());
    }

    #[test]
    fn the_provider_form_carries_the_pool_strategy() {
        let mut f = form("ok-provider", "https://example.com/v1");
        let input = validate_provider(&f, false, Capabilities::LLM_ONLY).unwrap();
        assert_eq!(
            input.key_strategy, "fill_first",
            "the default is fill_first"
        );
        assert_eq!(input.key_sticky_limit, 3);

        f.key_strategy = "round_robin".into();
        f.key_sticky_limit = "5".into();
        let input = validate_provider(&f, false, Capabilities::LLM_ONLY).unwrap();
        assert_eq!(input.key_strategy, "round_robin");
        assert_eq!(input.key_sticky_limit, 5);
    }

    #[test]
    fn tail4_takes_last_four_chars_safely() {
        // The helper moved into the key-pool module with the key itself.
        use crate::admin::provider_keys::tail4;
        assert_eq!(tail4("sk-upstream-test-key-1234"), "1234");
        assert_eq!(tail4("ab"), "ab");
        assert_eq!(tail4(""), "");
    }

    #[test]
    fn probe_classification_matches_the_contract() {
        assert_eq!(classify_probe(200), ProbeOutcome::Ok);
        assert_eq!(classify_probe(204), ProbeOutcome::Ok);
        assert_eq!(classify_probe(401), ProbeOutcome::Unauthorized);
        assert_eq!(classify_probe(403), ProbeOutcome::Unauthorized);
        assert_eq!(classify_probe(404), ProbeOutcome::Unreachable);
        assert_eq!(classify_probe(500), ProbeOutcome::Unreachable);
    }

    fn card_row(name: &str, id: i64) -> ProviderRow {
        ProviderRow {
            id,
            uid: format!("uid-{id}"),
            name: name.into(),
            display_name: name.into(),
            base_url: "https://example.com/v1".into(),
            auth_kind: "bearer".into(),
            extra_headers_json: "{}".into(),
            enabled: 1,
            created_at: 0,
            updated_at: 0,
            live_aliases: 0,
            live_keys: 1,
            total_keys: 1,
            key_strategy: "fill_first".into(),
            key_sticky_limit: 3,
            preset_slug: preset_slug_of_name(name).map(str::to_string),
            supports_llm: 1,
            supports_decision: 0,
        }
    }

    /// HYP-405 scope §2 — row ↔ preset is `provider.name == Preset.slug`, and
    /// nothing else. A hand-written name must never be folded into a preset.
    #[test]
    fn a_row_belongs_to_a_preset_only_when_the_slug_matches_exactly() {
        assert_eq!(preset_slug_of_name("openrouter"), Some("openrouter"));
        assert_eq!(preset_slug_of_name("  OpenRouter "), Some("openrouter"));
        assert_eq!(preset_slug_of_name("OLLAMA"), Some("ollama"));
        for other in [
            "openrouter-2",
            "my-gateway",
            "openrouter_2",
            "",
            "deepseekx",
        ] {
            assert_eq!(preset_slug_of_name(other), None, "{other} is not a preset");
        }
    }

    /// HYP-406 AC-4 — after `0004` the surviving row of a merge keeps the
    /// **smallest id**, so it can be the one the admin named `openrouter-2`
    /// (the name that used to create a second card). `preset_slug` is what the
    /// card must key off; matching on `name` would make that card disappear and
    /// a second card appear for the same upstream.
    #[test]
    fn a_merged_row_shows_one_card_even_when_its_name_is_not_the_slug() {
        let mut row = card_row("openrouter-2", 3);
        row.preset_slug = Some("openrouter".to_string());
        row.live_keys = 2;
        row.total_keys = 2;

        // A second, archived row of the same preset never reaches `build_cards`
        // (the query filters `archived_at IS NULL`), so one live row is the input.
        let cards = build_cards(&[row]);
        assert_eq!(
            cards.len(),
            PRESETS.len(),
            "a merged row must not add a fifth card: {:?}",
            cards.iter().map(|c| c.slug.as_str()).collect::<Vec<_>>()
        );
        let openrouter = cards.iter().find(|c| c.slug == "openrouter").unwrap();
        assert!(
            openrouter.configured,
            "the preset card finds the merged row"
        );
        assert_eq!(
            openrouter.provider_id,
            Some(3),
            "the card points at the surviving row, not at a name match"
        );
        assert_eq!(openrouter.key_count, 2, "both keys are on the one card");
        assert!(
            !cards.iter().any(|c| c.slug == "openrouter-2"),
            "the merged row must not also render as a custom card"
        );
    }

    /// The grid is the preset list, in `PRESETS` order, whatever the rows are —
    /// and a non-preset row is appended rather than dropped, because hiding a live
    /// provider would hide live traffic.
    #[test]
    fn the_grid_is_the_presets_whatever_the_rows_are() {
        let empty = build_cards(&[]);
        assert_eq!(empty.len(), PRESETS.len());
        assert_eq!(
            empty.iter().map(|c| c.slug.as_str()).collect::<Vec<_>>(),
            vec![
                "deepseek",
                "openrouter",
                "commandcode",
                "ollama",
                "verathos",
                "opencode-go"
            ],
            "the grid keeps PRESETS order so the layout is stable"
        );
        for card in &empty {
            assert!(!card.configured, "{} has no row", card.slug);
            assert!(!card.enabled, "{} is not on", card.slug);
            assert_eq!(card.provider_id, None);
            assert_eq!(card.state_label(), "chưa cấu hình");
            assert_eq!(
                card.toggle_action,
                format!("/providers/preset/{}/enable", card.slug),
                "an unconfigured card provisions its row on first use"
            );
            assert!(!card.has_probe(), "nothing to probe before the row exists");
        }

        // HYP-412: a provider that serves only the decision plane still gets
        // exactly one card — the capability is a badge, not a second card.
        let verathos = empty.iter().find(|c| c.slug == "verathos").unwrap();
        assert_eq!(
            verathos.capability_slug(),
            "decision",
            "the Verathos preset is decision-only"
        );
        assert_eq!(verathos.capability_label(), "Decision");
        // HYP-409: OpenRouter answers both planes, so its card says so.
        let openrouter = empty.iter().find(|c| c.slug == "openrouter").unwrap();
        assert_eq!(
            openrouter.capability_slug(),
            "llm+decision",
            "the OpenRouter preset serves both planes"
        );
        assert_eq!(openrouter.capability_label(), "LLM + Decision");
        for card in empty
            .iter()
            .filter(|c| c.slug != "verathos" && c.slug != "openrouter")
        {
            assert_eq!(
                card.capability_slug(),
                "llm",
                "{} stays llm-only",
                card.slug
            );
        }
        assert_eq!(
            empty
                .iter()
                .filter(|c| c.capability_slug() == "decision")
                .count(),
            1,
            "one decision preset, one card"
        );

        // One configured preset: still one card per preset, the row only changes its own.
        let rows = vec![card_row("openrouter", 7)];
        let cards = build_cards(&rows);
        assert_eq!(cards.len(), PRESETS.len(), "a row never adds a card");
        let openrouter = cards.iter().find(|c| c.slug == "openrouter").unwrap();
        assert!(openrouter.configured && openrouter.enabled);
        assert_eq!(openrouter.provider_id, Some(7));
        assert_eq!(openrouter.state_label(), "bật");
        assert_eq!(openrouter.toggle_action, "/providers/7/toggle");
        assert_eq!(openrouter.dialog_url, "/providers/dialog?preset=openrouter");
        assert_eq!(openrouter.fallback_url, "/providers/7");
        // A hand-written upstream gets its own card at the end, not a preset slot.
        let rows = vec![card_row("openrouter", 7), card_row("my-gateway", 9)];
        let cards = build_cards(&rows);
        assert_eq!(cards.len(), PRESETS.len() + 1);
        assert_eq!(cards.last().unwrap().slug, "my-gateway");
        assert_eq!(cards.last().unwrap().dialog_url, "/providers/dialog?id=9");
    }

    /// A preset that is configured but switched off is "tắt", not "chưa cấu
    /// hình": the row exists, so the admin's intent is off, not absent.
    #[test]
    fn a_disabled_row_reads_as_off_not_as_unconfigured() {
        let mut row = card_row("deepseek", 3);
        row.enabled = 0;
        let cards = build_cards(&[row]);
        let card = cards.iter().find(|c| c.slug == "deepseek").unwrap();
        assert!(card.configured);
        assert!(!card.enabled);
        assert_eq!(card.state_label(), "tắt");
        assert_eq!(card.state_class(), " is-off");
        assert_eq!(card.toggle_action, "/providers/3/toggle");
        assert!(card.has_probe(), "a configured row can still be probed");
    }

    /// The card's key line distinguishes "needs no key" from "has no key yet":
    /// showing the same word for both would make Ollama look broken.
    #[test]
    fn the_key_summary_separates_keyless_from_empty_pool() {
        let keyless = build_cards(&[])
            .into_iter()
            .find(|c| c.slug == "ollama")
            .unwrap();
        assert_eq!(keyless.auth_label, "không dùng key");
        assert_eq!(keyless.key_summary(), "—");

        let mut row = card_row("openrouter", 1);
        row.total_keys = 0;
        row.live_keys = 0;
        let empty = build_cards(&[row]);
        let card = empty.iter().find(|c| c.slug == "openrouter").unwrap();
        assert_eq!(card.key_summary(), "chưa có key");

        let mut row = card_row("openrouter", 1);
        row.total_keys = 2;
        let two = build_cards(&[row]);
        let card = two.iter().find(|c| c.slug == "openrouter").unwrap();
        assert_eq!(card.key_summary(), "2 key");
    }

    /// Stage 3 ended the redirect-from-inside-the-dialog design: a key action
    /// answers with the key card itself, so there is no destination to compute and
    /// nothing can navigate the operator out of the dialog. What must stay true is
    /// that the module has **no** page-reloading redirect on the grid/dialog path.
    #[test]
    fn the_grid_and_dialog_path_carries_no_redirect() {
        let source = include_str!("providers.rs");
        // The needle is assembled at run time so this test's own text cannot
        // match itself.
        let needle = concat!("Ok(crate::admin::", "redirect(");
        let calls = source.lines().filter(|line| line.contains(needle)).count();
        assert_eq!(
            calls, 0,
            "fragment answers only — no 302 on the grid/dialog path"
        );
        assert!(
            source.contains("fn form_redirect("),
            "the two standalone form pages keep a documented 302"
        );
    }

    #[test]
    fn header_names_are_readable_but_values_are_not_exposed() {
        let row = ProviderRow {
            id: 1,
            uid: "uid".into(),
            name: "p".into(),
            display_name: "P".into(),
            base_url: "https://example.com/v1".into(),
            auth_kind: "bearer".into(),
            extra_headers_json: r#"{"X-Title":"v1:secret"}"#.into(),
            enabled: 1,
            created_at: 0,
            updated_at: 0,
            live_aliases: 0,
            live_keys: 1,
            total_keys: 1,
            key_strategy: "fill_first".into(),
            key_sticky_limit: 3,
            preset_slug: None,
            supports_llm: 1,
            supports_decision: 0,
        };
        assert!(row.has_key());
        // The provider list shows the pool *size* after `0003`; the individual
        // last4 values live in the key table, so this row can never leak one.
        assert_eq!(row.masked_key(), "1 key");
        assert_eq!(row.header_names(), "X-Title");
        assert!(!row.masked_key().contains("9f2c"));
    }

    fn quota_row(name: &str, base_url: &str, preset_slug: Option<&str>) -> ProviderRow {
        ProviderRow {
            id: 7,
            uid: "uid-7".into(),
            name: name.into(),
            display_name: name.into(),
            base_url: base_url.into(),
            auth_kind: "bearer".into(),
            extra_headers_json: "{}".into(),
            enabled: 1,
            created_at: 0,
            updated_at: 0,
            live_aliases: 0,
            live_keys: 1,
            total_keys: 1,
            key_strategy: "fill_first".into(),
            key_sticky_limit: 3,
            preset_slug: preset_slug.map(str::to_string),
            supports_llm: 1,
            supports_decision: 0,
        }
    }

    #[test]
    fn a_configured_card_points_at_its_quota_fragment() {
        let row = quota_row("deepseek", "https://api.deepseek.com/v1", Some("deepseek"));
        let cards = build_cards(std::slice::from_ref(&row));
        let card = cards
            .iter()
            .find(|card| card.provider_id == Some(row.id))
            .expect("the live row owns its preset card");
        assert!(card.has_quota());
        assert_eq!(card.quota_url, "/providers/7/quota");
    }

    #[test]
    fn an_unconfigured_card_has_no_quota_url() {
        // The preset card of an upstream that was never created: no credential,
        // so no quota endpoint to point at.
        let cards = build_cards(&[]);
        assert!(cards.iter().all(|card| !card.has_quota()));
    }

    #[test]
    fn the_adapter_is_chosen_by_preset_then_by_host() {
        assert_eq!(
            quota_adapter_for(&quota_row(
                "deepseek",
                "https://api.deepseek.com/v1",
                Some("deepseek")
            ))
            .map(|adapter| adapter.id()),
            Some("balance")
        );
        // A hand-written row pointing at the same upstream still gets an adapter.
        assert_eq!(
            quota_adapter_for(&quota_row("my-ds", "https://api.deepseek.com/v1", None))
                .map(|adapter| adapter.id()),
            Some("balance")
        );
        assert_eq!(
            quota_adapter_for(&quota_row("my-or", "https://openrouter.ai/api/v1", None))
                .map(|adapter| adapter.id()),
            Some("key-usage")
        );
        assert_eq!(
            quota_adapter_for(&quota_row(
                "commandcode",
                "https://api.commandcode.ai/provider/v1",
                Some("commandcode")
            ))
            .map(|adapter| adapter.id()),
            Some("alpha-billing")
        );
        // HYP-463: the Go plan row, by preset and by host.
        assert_eq!(
            quota_adapter_for(&quota_row(
                "opencode-go",
                "https://opencode.ai/inference/go/openai/v1",
                Some("opencode-go")
            ))
            .map(|adapter| adapter.id()),
            Some("go-usage")
        );
        assert_eq!(
            quota_adapter_for(&quota_row(
                "my-go",
                "https://opencode.ai/inference/go/openai/v1",
                None
            ))
            .map(|adapter| adapter.id()),
            Some("go-usage")
        );
        assert_eq!(
            quota_adapter_for(&quota_row(
                "go-teams-key",
                "https://team.opencode.ai/inference/go/openai/v1",
                None
            ))
            .map(|adapter| adapter.id()),
            Some("go-usage")
        );
        assert!(quota_adapter_for(&quota_row("custom", "https://example.test/v1", None)).is_none());
    }

    /// HYP-441 Defect 1 / HYP-498 — the preset's headers are **row data** the row
    /// is born with, so the proxy can send them without knowing any slug. A value
    /// the admin typed under the same name wins (case-insensitive).
    #[test]
    fn a_preset_row_is_born_with_its_preset_headers() {
        let go = preset_by_slug("opencode-go");
        assert_eq!(
            with_preset_headers(Some(go), Vec::new()),
            vec![("x-opencode-session".to_string(), "{session}".to_string())],
            "the Go row carries the session header from birth"
        );
        assert_eq!(
            with_preset_headers(
                Some(go),
                vec![("X-OpenCode-Session".to_string(), "typed".to_string())]
            ),
            vec![("X-OpenCode-Session".to_string(), "typed".to_string())],
            "the admin's own value is not duplicated or overridden"
        );
        let commandcode = preset_by_slug("commandcode");
        assert_eq!(
            with_preset_headers(Some(commandcode), Vec::new()),
            vec![(
                "CommandCode-Session-Id".to_string(),
                "{session}".to_string()
            )],
            "the Command Code row carries the Provider API session header from birth"
        );
        assert_eq!(
            with_preset_headers(
                Some(commandcode),
                vec![(
                    "commandcode-session-id".to_string(),
                    "client-chosen".to_string()
                )]
            ),
            vec![(
                "commandcode-session-id".to_string(),
                "client-chosen".to_string()
            )],
            "case-insensitive match: an admin-configured session header wins"
        );
        assert!(with_preset_headers(None, Vec::new()).is_empty());
        assert!(
            with_preset_headers(Some(preset_by_slug("deepseek")), Vec::new()).is_empty(),
            "presets without default headers stay bare"
        );
    }

    /// HYP-441 minor: the catalogue override is keyed on the row still pointing
    /// at the preset's own `base_url` — an edited row keeps its own catalogue.
    /// Without this the `.filter(...)` in `row_models_url` could be deleted and
    /// the suite stayed green (QA M4).
    #[test]
    fn a_renamed_opencode_go_row_keeps_its_own_catalogue_url() {
        let preset = preset_by_slug("opencode-go");
        let mut row = card_row("opencode-go", 9);
        assert_eq!(row.preset_slug.as_deref(), Some("opencode-go"));

        row.base_url = "https://my-gateway.example/v1".to_string();
        assert_eq!(
            row_models_url(&row),
            "https://my-gateway.example/v1/models",
            "another base_url does not inherit the Go catalogue"
        );

        // The preset's own URL, with or without a trailing slash, still resolves.
        row.base_url = format!("{}/", preset.base_url);
        assert_eq!(row_models_url(&row), preset.models_url());
    }
}
