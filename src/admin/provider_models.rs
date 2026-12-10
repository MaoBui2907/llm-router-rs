//! Model catalogue of an upstream `GET {base_url}/models` (HYP-400).
//!
//! The old suggestion list only carried model **ids** (`suggestable_models`), so
//! the admin had to open the provider's website to learn a model's context
//! window, its output cap or its price. This module turns the same payload into
//! rows the dashboard can print, and owns the two decisions that must not be
//! guessed at the edge:
//!
//! * **free** means `pricing.prompt == 0 && pricing.completion == 0`, parsed as a
//!   number — never the `:free` model-name suffix. Measured upstream on
//!   08/12/2026: 4 of 15 free ids carry no suffix (`stealth/tinsel-alpha`,
//!   `google/lyria-3-pro-preview`, `google/lyria-3-clip-preview`, the
//!   "free models router" id), and `scaledown/summarize` has `completion == 0`
//!   with `prompt > 0`, so it is **not** free.
//! * **`-1`** is a *variable* price (auto router, Pareto router): printed as
//!   "biến động", never converted to a number and never counted as free.
//!
//! Prices are USD **per token** upstream and micro-USD **per 1M tokens** here:
//! `usd_per_token × 1e12`. A value that does not survive that conversion is
//! reported as missing (`—`) rather than printed as a wrong number.
//!
//! Nothing in here calls the network and nothing renders markup: the fragment is
//! `src/templates/providers/models.html`, so askama escapes the upstream `id`
//! and `name` (a model called `<img src=x onerror=…>` must stay text).

use askama::Template;
use serde_json::Value;

use crate::admin::view::{self, thousands};

/// One upstream model, already reduced to what the dashboard prints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    /// Upstream `id` — the string the alias must send, and the button value.
    pub id: String,
    /// Upstream `name`, when the upstream publishes one (`""` = none).
    pub name: String,
    /// `context_length`, already grouped for display (`""` = not published).
    pub context: String,
    /// `top_provider.max_completion_tokens`, grouped (`""` = not published).
    pub max_output: String,
    /// micro-USD / 1M token, or `None` when the upstream gave no usable number.
    pub price_in: Option<i64>,
    pub price_out: Option<i64>,
    pub price_cached: Option<i64>,
    /// `input_modalities → output_modalities` (`""` = not published).
    pub modality: String,
    /// `pricing.prompt == 0 && pricing.completion == 0`.
    pub free: bool,
    /// A price of `-1`: the upstream bills per routing decision, not per token.
    pub variable: bool,
}

/// The whole payload, ready for the fragment.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModelCatalogue {
    /// Every callable model, in upstream order.
    pub all: Vec<ModelInfo>,
    /// The subset kept after `?free=1` (empty when the filter is off).
    pub free_only: Vec<ModelInfo>,
    /// Whether the free filter is on, i.e. which of the two lists to print.
    pub free_filter: bool,
}

impl ModelCatalogue {
    /// The rows the fragment prints.
    pub fn rows(&self) -> &[ModelInfo] {
        if self.free_filter {
            &self.free_only
        } else {
            &self.all
        }
    }

    /// Messages per page — a 470-model upstream must not paint a 470-row table
    /// into a dashboard form, and the cut is stated, never silent.
    pub const PAGE_SIZE: usize = 50;

    /// Rows the current filter matched — `15` for the free filter on a
    /// 472-model upstream payload, `M` (all callable models) when the filter is
    /// off.
    pub fn matched(&self) -> usize {
        self.rows().len()
    }

    /// Every callable model the upstream published, before the free filter.
    pub fn total(&self) -> usize {
        self.all.len()
    }

    /// The rows of the current page, plus the (clamped) page number and offset.
    /// A page past the end clamps to the last one instead of rendering empty.
    pub fn page(&self, requested: usize) -> (usize, usize, &[ModelInfo]) {
        let rows = self.rows();
        let total = rows.len();
        if total == 0 {
            return (1, 0, rows);
        }
        let pages = total.div_ceil(Self::PAGE_SIZE);
        let page = requested.max(1).min(pages);
        let start = (page - 1) * Self::PAGE_SIZE;
        let end = (start + Self::PAGE_SIZE).min(total);
        (page, start, &rows[start..end])
    }
}

/// Parse one `GET {base_url}/models` payload into rows, keeping only the models
/// this router can call (same rule as `suggestable_models`: a model that
/// publishes `supported_endpoints` must list `/chat/completions`).
pub fn parse_models(payload: &Value, free_filter: bool) -> ModelCatalogue {
    let mut all = Vec::new();
    let Some(data) = payload.get("data").and_then(|data| data.as_array()) else {
        return ModelCatalogue::default();
    };
    for model in data {
        // A model with no id is unusable as an alias — skip it instead of
        // printing a nameless row.
        let Some(id) = model.get("id").and_then(|id| id.as_str()) else {
            continue;
        };
        if !supports_chat(model) {
            continue;
        }
        all.push(model_info(model, id));
    }
    let free_only = all.iter().filter(|m| m.free).cloned().collect();
    ModelCatalogue {
        all,
        free_only,
        free_filter,
    }
}

/// `supported_endpoints` gate — public so the alias suggestion list and this
/// catalogue cannot drift apart.
///
/// Two shapes mean the same thing: a gateway may publish
/// `supported_endpoints` (paths), while the Go catalogue publishes `api` (an
/// object keyed by API family). A model that declares either one is kept only
/// when it offers `chat-completions`; this router does no format translation, so
/// a `responses` / `messages` / gemini / decision / embeddings model would be an
/// alias that always fails.
pub fn supports_chat(model: &Value) -> bool {
    if let Some(api) = model.get("api").and_then(|api| api.as_object()) {
        return api.contains_key("chat-completions");
    }
    match model.get("supported_endpoints").and_then(|e| e.as_array()) {
        // No list published → the router cannot know, so keep it.
        None => true,
        Some(list) => list
            .iter()
            .filter_map(|endpoint| endpoint.as_str())
            .any(|endpoint| endpoint == "/chat/completions"),
    }
}

fn model_info(model: &Value, id: &str) -> ModelInfo {
    let (prompt, completion, cached) = prices(model);

    let free = matches!(
        (prompt, completion),
        (Some(Price::Fixed(0)), Some(Price::Fixed(0)))
    );
    // Either side of the pair being "variable" is enough to warn: `completion:
    // -1` with a fixed prompt still cannot be quoted as one price.
    let variable =
        matches!(prompt, Some(Price::Variable)) || matches!(completion, Some(Price::Variable));
    let modality_text = {
        let from_architecture = modality(model.get("architecture"));
        if from_architecture.is_empty() {
            modality_list(model.get("modalities"))
        } else {
            from_architecture
        }
    };

    ModelInfo {
        id: id.to_string(),
        name: model
            .get("name")
            .and_then(|name| name.as_str())
            .unwrap_or_default()
            .to_string(),
        context: tokens(
            model
                .get("context_length")
                .or_else(|| model.pointer("/limit/context")),
        ),
        max_output: tokens(
            model
                .get("top_provider")
                .and_then(|t| t.get("max_completion_tokens"))
                .or_else(|| model.pointer("/limit/output")),
        ),
        price_in: price_micro(prompt),
        price_out: price_micro(completion),
        price_cached: price_micro(cached),
        modality: modality_text,
        free,
        variable,
    }
}

/// The three prices of a model, in whichever vocabulary the upstream speaks:
/// the usual `pricing.*` (USD **per token**) or the Go catalogue's
/// `cost.text.*` (USD **per 1M**). Reading only one shape would print
/// `—` for every Go model.
fn prices(model: &Value) -> (Option<Price>, Option<Price>, Option<Price>) {
    if let Some(pricing) = model.get("pricing") {
        return (
            price(pricing, "prompt"),
            price(pricing, "completion"),
            price(pricing, "input_cache_read"),
        );
    }
    (
        price_per_mtok(model.pointer("/cost/text/input/price")),
        price_per_mtok(model.pointer("/cost/text/output/price")),
        price_per_mtok(model.pointer("/cost/text/input/cache/read")),
    )
}

/// What one `pricing.*` value says. `-1` is not a price of -1 USD: the upstream
/// uses it for "this is an auto router, the cost depends on the model it picks".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Price {
    /// micro-USD / 1M tokens (already converted from USD/token).
    Fixed(i64),
    Variable,
}

fn price(pricing: &Value, key: &str) -> Option<Price> {
    // Upstream sends strings (`"0.0000025"`); a number is accepted too because
    // other OpenAI-shaped upstreams do that.
    // USD/token → micro-USD/1M token: ×1e6 (micro) ×1e6 (per million) = ×1e12.
    price_from(pricing.get(key)?, 1e12)
}

/// `cost.text.*` carries USD **per 1M tokens**, so ×1e6 (to micro) is the whole
/// conversion.
fn price_per_mtok(raw: Option<&Value>) -> Option<Price> {
    price_from(raw?, 1e6)
}

fn price_from(raw: &Value, factor: f64) -> Option<Price> {
    let text = match raw {
        Value::String(text) => text.trim().to_string(),
        Value::Number(number) => number.to_string(),
        _ => return None,
    };
    if text.is_empty() {
        return None;
    }
    let amount: f64 = text.parse().ok()?;
    if !amount.is_finite() {
        return None;
    }
    if amount < 0.0 {
        // `-1`, and anything else negative, is the variable-price marker.
        return Some(Price::Variable);
    }
    let micro = (amount * factor).round();
    if micro > i64::MAX as f64 {
        return None;
    }
    Some(Price::Fixed(micro as i64))
}

fn price_micro(price: Option<Price>) -> Option<i64> {
    match price? {
        Price::Fixed(micro) => Some(micro),
        // A variable price has no number to show.
        Price::Variable => None,
    }
}

fn tokens(value: Option<&Value>) -> String {
    let Some(number) = value.and_then(to_i64) else {
        return String::new();
    };
    if number <= 0 {
        return String::new();
    }
    thousands(number)
}

fn to_i64(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_i64().or_else(|| {
            let float = number.as_f64()?;
            (float.is_finite() && float >= 0.0 && float <= i64::MAX as f64).then_some(float as i64)
        }),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

/// `text+image->text` rebuilt from the two modality arrays, so the cell does not
/// depend on the upstream's own `modality` string being present.
fn modality(architecture: Option<&Value>) -> String {
    let Some(architecture) = architecture else {
        return String::new();
    };
    let side = |key: &str| -> String {
        architecture
            .get(key)
            .and_then(|value| value.as_array())
            .map(|list| join_modalities(list))
            .unwrap_or_default()
    };
    let input = side("input_modalities");
    let output = side("output_modalities");
    match (input.is_empty(), output.is_empty()) {
        (true, true) => architecture
            .get("modality")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string(),
        (false, true) => input,
        (true, false) => format!("→{output}"),
        (false, false) => format!("{input}→{output}"),
    }
}

/// The Go catalogue shape: `modalities: {input: [...], output: [...]}` with MIME
/// types (`image/jpeg`). Only the family matters in a table cell.
fn modality_list(modalities: Option<&Value>) -> String {
    let Some(modalities) = modalities else {
        return String::new();
    };
    let side = |key: &str| -> String {
        modalities
            .get(key)
            .and_then(|value| value.as_array())
            .map(|list| join_modalities(list))
            .unwrap_or_default()
    };
    let input = side("input");
    let output = side("output");
    match (input.is_empty(), output.is_empty()) {
        (true, true) => String::new(),
        (false, true) => input,
        (true, false) => format!("→{output}"),
        (false, false) => format!("{input}→{output}"),
    }
}

/// Deduplicated, MIME-truncated modality names joined with `+`; insertion order
/// is the upstream's, so the cell is stable for a given payload.
fn join_modalities(list: &[Value]) -> String {
    let mut out: Vec<&str> = Vec::new();
    for item in list.iter().filter_map(|item| item.as_str()) {
        let family = item.split('/').next().unwrap_or(item);
        if !family.is_empty() && !out.contains(&family) {
            out.push(family);
        }
    }
    out.join("+")
}

/// A price cell: `—` when unpriced/unknown, "biến động" when the upstream said
/// `-1`, otherwise micro-USD / 1M plus the USD equivalent.
pub fn price_cell(price: Option<i64>, variable: bool) -> String {
    if variable {
        return "biến động".to_string();
    }
    match price {
        None => "—".to_string(),
        Some(micro) => format!("{} ({})", thousands(micro), view::price_per_mtok(micro)),
    }
}

/// A model as the fragment prints it: every cell is a pre-rendered string, so the
/// template never formats a number and `—` is decided in one place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRow {
    pub id: String,
    pub name: String,
    pub context: String,
    pub max_output: String,
    pub price_in: String,
    pub price_out: String,
    pub price_cached: String,
    pub modality: String,
    pub free: bool,
    pub variable: bool,
}

impl ModelRow {
    fn from_info(info: &ModelInfo) -> Self {
        Self {
            id: info.id.clone(),
            name: info.name.clone(),
            context: dash(&info.context),
            max_output: dash(&info.max_output),
            price_in: price_cell(info.price_in, info.variable),
            price_out: price_cell(info.price_out, info.variable),
            price_cached: price_cell(info.price_cached, false),
            modality: dash(&info.modality),
            free: info.free,
            variable: info.variable,
        }
    }
}

/// An unpublished field is `—`, never a fabricated `0`.
fn dash(value: &str) -> String {
    if value.is_empty() {
        "—".to_string()
    } else {
        value.to_string()
    }
}

/// The htmx fragment (`src/templates/providers/models.html`).
#[derive(Template)]
#[template(path = "providers/models.html")]
pub struct ModelsTemplate {
    /// `false` for any non-`ok` outcome: the fragment then prints the error badge.
    ok: bool,
    outcome: &'static str,
    detail: String,
    total: usize,
    /// Rows on **this page** — what the fragment actually printed.
    shown: usize,
    /// Rows the filter matched, which is `total` when the filter is off.
    matched: usize,
    free_filter: bool,
    page: usize,
    pages: usize,
    page_size: usize,
    /// `true` only where clicking an id can actually fill a field — the alias
    /// form. The provider panel prints the same fragment with no
    /// `#upstream_model` on the page, so a button there would advertise a
    /// "điền model" action that silently does nothing (CTO D2 of HYP-400).
    pickable: bool,
    /// Full hrefs, built here so every link keeps the current `free`/`pick`
    /// state without the template concatenating query strings.
    toggle_href: String,
    clear_href: String,
    prev_href: String,
    next_href: String,
    rows: Vec<ModelRow>,
}

/// Render the fragment for one fetch. `page` is the requested page (1-based); a
/// page past the end clamps to the last one instead of rendering an empty list.
pub fn render(
    provider_id: i64,
    outcome: &'static str,
    detail: &str,
    catalogue: &ModelCatalogue,
    page: usize,
    pickable: bool,
) -> Result<String, askama::Error> {
    let ok = outcome == "ok";
    let (page, _start, rows) = catalogue.page(page);
    let matched = catalogue.matched();
    let pages = matched.div_ceil(ModelCatalogue::PAGE_SIZE).max(1);
    // One place builds every link: `free` and `pick` are independent axes, and a
    // toggle that dropped `pick` would turn the alias form's buttons back into
    // text after the first click.
    let link = |free: bool, page: usize| -> String {
        let mut query = Vec::new();
        if free {
            query.push("free=1".to_string());
        }
        if pickable {
            query.push("pick=1".to_string());
        }
        if page > 1 {
            query.push(format!("page={page}"));
        }
        if query.is_empty() {
            format!("/providers/{provider_id}/models")
        } else {
            format!("/providers/{provider_id}/models?{}", query.join("&"))
        }
    };
    ModelsTemplate {
        ok,
        outcome,
        detail: detail.to_string(),
        total: catalogue.total(),
        shown: rows.len(),
        matched,
        free_filter: catalogue.free_filter,
        page,
        pages,
        page_size: ModelCatalogue::PAGE_SIZE,
        pickable,
        toggle_href: link(!catalogue.free_filter, 1),
        clear_href: link(false, 1),
        prev_href: link(catalogue.free_filter, page.saturating_sub(1).max(1)),
        next_href: link(catalogue.free_filter, (page + 1).min(pages)),
        rows: rows.iter().map(ModelRow::from_info).collect(),
    }
    .render()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn payload() -> Value {
        serde_json::json!({
            "object": "list",
            "data": [
                {
                    "id": "stealth/tinsel-alpha",
                    "name": "Tinsel Alpha",
                    "context_length": 1048576,
                    "architecture": {
                        "input_modalities": ["text", "image"],
                        "output_modalities": ["text"]
                    },
                    "pricing": {"prompt": "0", "completion": "0"},
                    "top_provider": {"max_completion_tokens": 943718}
                },
                {
                    "id": "scaledown/summarize",
                    "name": "ScaleDown: Summarize",
                    "context_length": 1000000,
                    "architecture": {"input_modalities": ["text"], "output_modalities": ["text"]},
                    "pricing": {"prompt": "0.00000004", "completion": "0"},
                    "top_provider": {"max_completion_tokens": 4000}
                },
                {
                    "id": "vendor/auto",
                    "name": "Auto Router",
                    "context_length": 2000000,
                    "architecture": {"input_modalities": ["text"], "output_modalities": ["text"]},
                    "pricing": {"prompt": "-1", "completion": "-1"},
                    "top_provider": {"max_completion_tokens": null}
                },
                {
                    "id": "openai/gpt-5.4",
                    "name": "OpenAI: GPT-5.4",
                    "context_length": 1050000,
                    "architecture": {"input_modalities": ["text"], "output_modalities": ["text"]},
                    "pricing": {
                        "prompt": "0.0000025",
                        "completion": "0.000015",
                        "input_cache_read": "0.00000025"
                    },
                    "top_provider": {"max_completion_tokens": 128000}
                },
                {
                    "id": "google/gemma-4-31b-it:free",
                    "name": "Google: Gemma 4 31B (free)",
                    "context_length": 262144,
                    "pricing": {"prompt": "0", "completion": "0"},
                    "top_provider": {"max_completion_tokens": 32768}
                },
                {
                    "id": "claude-opus-5",
                    "name": "Claude Opus 5",
                    "supported_endpoints": ["/messages"],
                    "pricing": {"prompt": "0", "completion": "0"}
                },
                {"name": "no id at all"}
            ]
        })
    }

    #[test]
    fn free_is_decided_by_pricing_not_by_the_name_suffix() {
        let catalogue = parse_models(&payload(), false);
        let by_id = |id: &str| {
            catalogue
                .all
                .iter()
                .find(|m| m.id == id)
                .unwrap_or_else(|| panic!("{id} missing"))
        };
        // Free without a `:free` suffix.
        assert!(by_id("stealth/tinsel-alpha").free, "pricing 0/0 is free");
        // `completion == 0` but `prompt > 0` is not free.
        assert!(
            !by_id("scaledown/summarize").free,
            "a zero completion price alone is not a free model"
        );
        // `-1` is variable, and variable is not free.
        let auto = by_id("vendor/auto");
        assert!(auto.variable);
        assert!(!auto.free);
        assert_eq!(auto.price_in, None, "a variable price has no number");
    }

    #[test]
    fn prices_convert_to_micro_usd_per_million_tokens() {
        let catalogue = parse_models(&payload(), false);
        let gpt = catalogue
            .all
            .iter()
            .find(|m| m.id == "openai/gpt-5.4")
            .expect("gpt-5.4 in fixture");
        assert_eq!(gpt.price_in, Some(2_500_000), "0.0000025 USD/token");
        assert_eq!(gpt.price_out, Some(15_000_000));
        assert_eq!(gpt.price_cached, Some(250_000));
        assert_eq!(gpt.context, "1\u{202f}050\u{202f}000");
        assert_eq!(gpt.max_output, "128\u{202f}000");
        assert_eq!(gpt.modality, "text→text");
    }

    #[test]
    fn the_free_filter_keeps_only_priced_zero_models() {
        let all = parse_models(&payload(), false);
        assert_eq!(all.total(), 5, "the /messages-only model is dropped");
        let free = parse_models(&payload(), true);
        let ids: Vec<&str> = free.rows().iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["stealth/tinsel-alpha", "google/gemma-4-31b-it:free"],
            "the free toggle hides variable-priced routers and non-free models"
        );
        assert_eq!(free.matched(), 2);
        assert_eq!(free.total(), 5, "the count line states N/M");
    }

    #[test]
    fn missing_fields_become_empty_cells_instead_of_zeroes() {
        let catalogue = parse_models(
            &serde_json::json!({
                "data": [{"id": "bare-model"}]
            }),
            false,
        );
        let model = &catalogue.all[0];
        assert_eq!(model.context, "");
        assert_eq!(model.max_output, "");
        assert_eq!(model.price_in, None);
        assert_eq!(model.price_cached, None);
        assert_eq!(model.modality, "");
        assert_eq!(price_cell(model.price_in, model.variable), "—");
        assert!(!model.free, "unknown pricing is not free");
    }

    #[test]
    fn a_malformed_payload_yields_no_rows() {
        assert!(parse_models(&serde_json::json!({}), false).all.is_empty());
        assert!(parse_models(&serde_json::json!({"data": "nope"}), false)
            .all
            .is_empty());
    }

    #[test]
    fn pages_are_bounded_and_never_lose_rows_silently() {
        let data: Vec<Value> = (0..ModelCatalogue::PAGE_SIZE + 7)
            .map(|index| serde_json::json!({"id": format!("model-{index}"), "pricing": {"prompt": "0", "completion": "0"}}))
            .collect();
        let catalogue = parse_models(&serde_json::json!({"data": data}), false);
        assert_eq!(catalogue.total(), ModelCatalogue::PAGE_SIZE + 7);
        let (page, start, rows) = catalogue.page(1);
        assert_eq!((page, start, rows.len()), (1, 0, ModelCatalogue::PAGE_SIZE));
        let (page, start, rows) = catalogue.page(2);
        assert_eq!((page, start, rows.len()), (2, ModelCatalogue::PAGE_SIZE, 7));
        // A page past the end clamps to the last page rather than rendering empty.
        let (page, start, rows) = catalogue.page(99);
        assert_eq!((page, start, rows.len()), (2, ModelCatalogue::PAGE_SIZE, 7));
    }

    #[test]
    fn the_price_cell_marks_variable_prices_instead_of_printing_a_number() {
        assert_eq!(
            price_cell(Some(2_500_000), false),
            "2\u{202f}500\u{202f}000 (2.5)"
        );
        assert_eq!(price_cell(None, true), "biến động");
        assert_eq!(price_cell(Some(0), false), "0 (0)");
    }

    /// HYP-441 — the OpenCode Go catalogue (`GET .../go/v1/models`, real payload,
    /// no key needed) speaks a different shape than the gateways above:
    ///
    /// * `api: {<family>: …}` instead of `supported_endpoints` — 17 of its 37
    ///   models are `chat-completions`; the `responses` / `messages` / gemini /
    ///   decision / embeddings ones are unusable through this router;
    /// * `cost.text.*` in USD **per 1M** instead of `pricing.*` in USD per token;
    /// * `limit.context` / `limit.output` instead of `context_length` /
    ///   `top_provider.max_completion_tokens`;
    /// * `modalities.{input,output}` with MIME types.
    ///
    /// Every number below is the upstream's own; the fixture is the payload as
    /// it came back (no hand-editing), so a catalogue change shows up as a diff
    /// rather than as a silently wrong price.
    const GO_FIXTURE: &str = include_str!("../../tests/fixtures/opencode_go_models.json");

    fn go_catalogue() -> ModelCatalogue {
        parse_models(
            &serde_json::from_str(GO_FIXTURE).expect("fixture is JSON"),
            false,
        )
    }

    #[test]
    fn the_go_catalogue_keeps_only_chat_completions_models() {
        let catalogue = go_catalogue();
        assert_eq!(
            catalogue.total(),
            17,
            "17 of 37 Go models answer /chat/completions"
        );
        let ids: Vec<&str> = catalogue.all.iter().map(|m| m.id.as_str()).collect();
        for kept in [
            "deepseek-v4.1-flash",
            "glm-5.4",
            "kimi-k3.1-pro",
            "minimax-m4",
        ] {
            assert!(ids.contains(&kept), "{kept} is a chat model: {ids:?}");
        }
        for dropped in [
            "grok-4.7",               // responses
            "claude-haiku-5-5",       // anthropic /messages
            "gemini-4-argon",         // google generate-content
            "jev-1.14",               // decision /systemone
            "text-embedding-3-small", // embeddings
        ] {
            assert!(!ids.contains(&dropped), "{dropped} is not callable here");
        }
    }

    #[test]
    fn go_cost_text_is_usd_per_million_not_per_token() {
        let catalogue = go_catalogue();
        let flash = catalogue
            .all
            .iter()
            .find(|m| m.id == "deepseek-v4.1-flash")
            .expect("deepseek-v4.1-flash in the Go catalogue");
        // `cost.text.input.price: 0.15` → 150 000 micro-USD / 1M tokens.
        assert_eq!(flash.price_in, Some(150_000));
        assert_eq!(flash.price_out, Some(600_000));
        assert_eq!(flash.price_cached, Some(3_000));
        assert!(!flash.free);
        assert_eq!(flash.context, "1\u{202f}000\u{202f}000");
        assert_eq!(flash.max_output, "384\u{202f}000");
        assert_eq!(flash.modality, "text+image→text");
        assert_eq!(flash.name, "DeepSeek V4.1 Flash 1017");
    }

    #[test]
    fn the_go_free_tier_models_are_priced_zero_not_guessed() {
        let catalogue = go_catalogue();
        let free: Vec<&str> = catalogue.free_only.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            free,
            vec!["iceman-contributor-free", "beam-contributor"],
            "free is decided by cost 0/0, per the catalogue"
        );
    }

    /// HYP-441 minor: a model that publishes **both** shapes — an `api` object
    /// and a `supported_endpoints` list — is judged by `api`, because that is the
    /// per-family wiring the gateway actually routes on. Pinned so a future
    /// catalogue carrying `api` for another reason cannot silently drop chat
    /// models without a red test.
    #[test]
    fn a_model_publishing_api_and_supported_endpoints_is_judged_by_api() {
        let via_api_off = json!({
            "id": "responses-only",
            "api": {"responses": {"base_url": "https://example.test/responses"}},
            "supported_endpoints": ["/chat/completions"]
        });
        assert!(
            !supports_chat(&via_api_off),
            "api wins: no chat-completions family, so no chat"
        );

        let via_api_on = json!({
            "id": "both",
            "api": {"chat-completions": {"base_url": "https://example.test/chat"}},
            "supported_endpoints": ["/messages"]
        });
        assert!(supports_chat(&via_api_on), "api wins the other way too");

        // No `api`: the list decides, and a missing list keeps the model.
        assert!(supports_chat(&json!({
            "id": "openrouter-style",
            "supported_endpoints": ["/chat/completions"]
        })));
        assert!(!supports_chat(&json!({
            "id": "messages-only",
            "supported_endpoints": ["/messages"]
        })));
        assert!(supports_chat(&json!({"id": "bare"})));
    }
}
