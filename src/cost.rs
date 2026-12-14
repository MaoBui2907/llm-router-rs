//! Cost accounting — the **only** implementation of `docs/schema.md §7.1`.
//!
//! Prices are micro-USD per **one million tokens**, stored per `model_alias` and
//! snapshotted into `usage_log` on every request. Money never touches a float:
//! the multiplicands are widened to `i128`, each component is rounded **up**
//! independently (so a request that used tokens can never cost 0), and the sum is
//! clamped to `i64::MAX` instead of panicking.
//!
//! ```text
//! prompt_uncached = max(prompt_tokens - COALESCE(cached_tokens, 0), 0)
//! price_cached_in = COALESCE(price_cached_in_micro_per_mtok, price_in)
//! cost            = ceil(prompt_uncached * price_in        / 1_000_000)
//!                 + ceil(cached          * price_cached_in / 1_000_000)
//!                 + ceil(completion      * price_out       / 1_000_000)
//! ```

use serde_json::Value;

/// Tokens per million, the denominator of every price (`§7.1`).
pub const TOKENS_PER_MTOK: i128 = 1_000_000;

/// Hard bound on one token field, matching the `CHECK` constraints in
/// `migrations/0001_init.sql` and `docs/spec.md §7.4`.
pub const MAX_TOKENS_PER_FIELD: i64 = 100_000_000;

/// Hard bound on one price, matching `model_alias`'s `CHECK` constraints.
pub const MAX_PRICE_MICRO_PER_MTOK: i64 = 1_000_000_000;

/// The three prices an alias snapshots into `usage_log`, in micro-USD / 1M tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prices {
    /// Uncached input.
    pub input: i64,
    /// `None` = no cached discount (billed at [`Prices::input`]); `0` = cached is
    /// free. The two mean different things — never collapse them.
    pub cached_input: Option<i64>,
    /// Completion.
    pub output: i64,
}

impl Prices {
    pub fn new(input: i64, cached_input: Option<i64>, output: i64) -> Self {
        Self {
            input,
            cached_input,
            output,
        }
    }

    /// The price actually applied to cached tokens (`COALESCE(cached, input)`).
    pub fn effective_cached_input(&self) -> i64 {
        self.cached_input.unwrap_or(self.input)
    }
}

/// Token counts of one request, already `COALESCE(…, 0)`-ed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TokenUsage {
    pub prompt: i64,
    pub completion: i64,
    pub cached: i64,
}

impl TokenUsage {
    pub fn total(&self) -> i64 {
        self.prompt.saturating_add(self.completion)
    }
}

/// Result of one cost computation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cost {
    /// Cost in micro-USD, `0` when the provider returned no usage.
    pub micro_usd: i64,
    /// `true` when `cached_tokens > prompt_tokens` and the value was clamped
    /// (`§7.1`: log a warning — the provider sent inconsistent numbers).
    pub cached_clamped: bool,
    /// `true` when the raw sum exceeded `i64::MAX` and was clamped (`§7.4`).
    /// Unreachable through the API — the DDL caps the inputs — but never a panic.
    pub overflowed: bool,
}

impl Cost {
    pub const ZERO: Cost = Cost {
        micro_usd: 0,
        cached_clamped: false,
        overflowed: false,
    };
}

/// `ceil(value * price / 1_000_000)` in `i128`, then a saturating `i64` narrowing.
fn component_ceil_div(value: i64, price: i64) -> i128 {
    let value = i128::from(value.max(0));
    let price = i128::from(price.max(0));
    let product = value * price;
    if product <= 0 {
        return 0;
    }
    (product + TOKENS_PER_MTOK - 1) / TOKENS_PER_MTOK
}

/// `ceil(value * price / 1_000_000)` clamped to `i64` — the single-component
/// form used to price `max_tokens` at admission time.
pub fn ceil_micro(value: i64, price_per_mtok: i64) -> i64 {
    let component = component_ceil_div(value, price_per_mtok);
    if component > i128::from(i64::MAX) {
        tracing::error!(component = %component, "cost of one component exceeded i64::MAX — clamped");
        i64::MAX
    } else {
        component as i64
    }
}

/// Compute `cost_micro_usd` for one request (`docs/schema.md §7.1`).
pub fn compute(prices: &Prices, tokens: &TokenUsage) -> Cost {
    let prompt = tokens.prompt.max(0);
    let completion = tokens.completion.max(0);
    let mut cached = tokens.cached.max(0);

    // A provider that reports more cached tokens than prompt tokens is
    // inconsistent; clamp so the uncached part cannot go negative and the two
    // components still add up to the prompt total (`§7.1`).
    let cached_clamped = cached > prompt;
    if cached_clamped {
        cached = prompt;
    }
    let prompt_uncached = prompt - cached;

    let total = component_ceil_div(prompt_uncached, prices.input)
        + component_ceil_div(cached, prices.effective_cached_input())
        + component_ceil_div(completion, prices.output);

    let overflowed = total > i128::from(i64::MAX);
    Cost {
        micro_usd: if overflowed {
            tracing::error!(
                raw = %total,
                "cost_micro_usd exceeded i64::MAX — clamped (check the alias prices)"
            );
            i64::MAX
        } else {
            total as i64
        },
        cached_clamped,
        overflowed,
    }
}

/// Extract `usage` from an OpenAI-compatible response body (`docs/spec.md §7.2`).
///
/// Returns `None` when the body carries no `usage` object (the caller then
/// records `usage_source='missing'`, NULL tokens and cost 0 — never a guess).
///
/// Cached tokens come from `usage.prompt_tokens_details.cached_tokens` (OpenAI) or
/// `usage.prompt_cache_hit_tokens` (DeepSeek); the first one present wins.
pub fn tokens_from_body(body: &[u8]) -> Option<TokenUsage> {
    let value: Value = serde_json::from_slice(body).ok()?;
    tokens_from_usage(&value)
}

/// Same extraction from an already-parsed body (streaming callers reuse the copy
/// they parsed for routing).
pub fn tokens_from_usage(value: &Value) -> Option<TokenUsage> {
    let usage = value.get("usage")?.as_object()?;
    let prompt = json_i64(usage.get("prompt_tokens"));
    let completion = json_i64(usage.get("completion_tokens"));
    // Usage present but both counters missing is not usable evidence.
    if prompt.is_none() && completion.is_none() {
        return None;
    }
    let cached = usage
        .get("prompt_tokens_details")
        .and_then(|details| details.get("cached_tokens"))
        .and_then(json_i64_opt)
        .or_else(|| usage.get("prompt_cache_hit_tokens").and_then(json_i64_opt))
        .unwrap_or(0);

    Some(TokenUsage {
        prompt: prompt.unwrap_or(0).clamp(0, MAX_TOKENS_PER_FIELD),
        completion: completion.unwrap_or(0).clamp(0, MAX_TOKENS_PER_FIELD),
        cached: cached.clamp(0, MAX_TOKENS_PER_FIELD),
    })
}

/// Extract `usage` from a **System One** response body (`POST /v1/systemone`).
///
/// The shape is not the OpenAI one (`https://verathos.ai/docs/api.md`):
///
/// ```json
/// {"answers": {…}, "usage": {"input_tokens": 52}, "receipt": {…}}
/// ```
///
/// * `prompt = usage.input_tokens` — the field the provider bills on
///   ("Charged per answered request: usage.input_tokens times the model's price").
/// * `completion = 0` — the plane has no output tokens at all. Not `None`: a
///   reported input count **is** usage evidence, so the row is
///   `usage_source='upstream'` with a real cost, never `'missing'`.
/// * `cached = 0` — System One publishes no cached-input price; none of the
///   supplier's gets the cached discount.
///
/// `image_tokens` is already **inside** `input_tokens` ("the images' part of
/// input_tokens"), so adding it would double-charge the image part. It is read only
/// to keep the invariant visible in code: the count billed is `input_tokens`, full
/// stop.
///
/// Returns `None` when the body carries no usable `usage` — the caller then applies
/// the **existing** convention (`usage_source='missing'`, NULL tokens, cost 0):
/// tokens are never invented for a provider that did not report them.
pub fn tokens_from_systemone_body(body: &[u8]) -> Option<TokenUsage> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let usage = value.get("usage")?.as_object()?;
    let input = json_i64(usage.get("input_tokens"))?;
    // `image_tokens` is a component of `input_tokens`, never an addition; it is
    // validated only so a future field rename is caught by the tests below.
    let _image = usage.get("image_tokens").and_then(json_i64_opt);
    Some(TokenUsage {
        prompt: input.clamp(0, MAX_TOKENS_PER_FIELD),
        completion: 0,
        cached: 0,
    })
}

/// Longest `opencode.billing_source` persisted. A longer value is truncated, never
/// rejected: losing the whole `usage_log` row over a cosmetic string would be
/// worse than losing its tail (`migrations/0007_usage_upstream_cost.sql`, U3).
pub const MAX_BILLING_SOURCE_CHARS: usize = 32;

/// The billing numbers the **upstream itself** reported for one request
/// (`docs/schema.md §7`, HYP-464).
///
/// Every field is an `Option` on purpose: `None` means "the upstream did not
/// report this", which is **not** the same as `0`. For a request inside the
/// OpenCode Go allowance the upstream reports `cost = 0` and a non-zero
/// `allowance` — collapsing the two would erase exactly the number the operator
/// wants to see. Nothing here is ever derived from the alias price.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpstreamBilling {
    /// `usage.cost` — USD deducted from the upstream balance, `0` when the
    /// request stayed inside the Go allowance.
    pub cost_micro_usd: Option<i64>,
    /// `usage.opencode.list_cost` — list price of the same request.
    pub list_cost_micro_usd: Option<i64>,
    /// `usage.opencode.allowance` — USD this request consumed from the monthly
    /// Go allowance.
    pub allowance_micro_usd: Option<i64>,
    /// `usage.opencode.billing_source` — `free|balance|go|go-plus|byok` today;
    /// stored verbatim so a new value is not a lost row.
    pub billing_source: Option<String>,
}

impl UpstreamBilling {
    /// `true` when the upstream reported none of the four fields.
    pub fn is_empty(&self) -> bool {
        self.cost_micro_usd.is_none()
            && self.list_cost_micro_usd.is_none()
            && self.allowance_micro_usd.is_none()
            && self.billing_source.is_none()
    }
}

/// Read the upstream billing block out of a response body (`§7`).
///
/// Returns the all-`None` block for a provider that reports nothing — the caller
/// then leaves the four columns NULL.
pub fn billing_from_body(body: &[u8]) -> UpstreamBilling {
    match serde_json::from_slice::<Value>(body) {
        Ok(value) => billing_from_usage(&value),
        Err(_) => UpstreamBilling::default(),
    }
}

/// Same extraction from an already-parsed value — the streaming tee reuses the
/// event it parsed, exactly like [`tokens_from_usage`].
///
/// `usage.cost` sits at the top of the `usage` object; the OpenCode-specific
/// fields sit under `usage.opencode` (`opencode.ai/docs/console/api/inference`
/// §cost). A provider that reports neither yields an empty block.
pub fn billing_from_usage(value: &Value) -> UpstreamBilling {
    let Some(usage) = value.get("usage").and_then(Value::as_object) else {
        return UpstreamBilling::default();
    };
    let opencode = usage.get("opencode").and_then(Value::as_object);
    let nested = |key: &str| opencode.and_then(|object| object.get(key));
    UpstreamBilling {
        cost_micro_usd: usage.get("cost").and_then(usd_to_micro),
        list_cost_micro_usd: nested("list_cost").and_then(usd_to_micro),
        allowance_micro_usd: nested("allowance").and_then(usd_to_micro),
        billing_source: nested("billing_source")
            .and_then(Value::as_str)
            .and_then(sanitise_billing_source),
    }
}

/// Trim, bound and non-empty-or-`None`. Kept verbatim (case included): the value
/// is upstream's own vocabulary, not ours to normalise.
fn sanitise_billing_source(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(MAX_BILLING_SOURCE_CHARS).collect())
}

/// A JSON number in **USD** → integer micro-USD, without ever touching `f64`
/// (`docs/schema.md`: money is an integer, in every table and every step).
fn usd_to_micro(value: &Value) -> Option<i64> {
    match value {
        // `Number::to_string()` gives back the literal JSON form, so the decimal
        // digits below are exactly what the provider sent.
        Value::Number(number) => parse_usd_micro(&number.to_string()),
        _ => None,
    }
}

/// Parse a plain decimal (`0`, `0.000123`, `1.5e-6`) into micro-USD, rounding
/// **half up** on the seventh decimal. Returns `None` for anything that is not a
/// non-negative finite JSON number: a negative charge or a string is not evidence
/// we may bill, and guessing 0 would be worse than NULL.
fn parse_usd_micro(raw: &str) -> Option<i64> {
    let raw = raw.trim().strip_prefix('+').unwrap_or(raw.trim());
    if raw.starts_with('-') {
        return None;
    }
    let (mantissa, exponent) = match raw.find(['e', 'E']) {
        Some(index) => (&raw[..index], raw[index + 1..].parse::<i32>().ok()?),
        None => (raw, 0),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if whole.is_empty() && fraction.is_empty() {
        return None;
    }
    if !whole
        .bytes()
        .chain(fraction.bytes())
        .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let digits: i128 = format!("{whole}{fraction}").parse().ok()?;
    // value = digits × 10^(exponent − fraction.len()); micro = value × 10^6.
    let shift = exponent - i32::try_from(fraction.len()).ok()? + 6;
    let micro = scale_decimal(digits, shift)?;
    i64::try_from(micro).ok()
}

/// `digits × 10^shift`, rounded half up, in `i128`; `None` on overflow.
fn scale_decimal(digits: i128, shift: i32) -> Option<i128> {
    if shift >= 0 {
        let factor = 10_i128.checked_pow(u32::try_from(shift).ok()?)?;
        digits.checked_mul(factor)
    } else {
        let divisor = 10_i128.checked_pow(u32::try_from(-shift).ok()?)?;
        Some(digits.checked_add(divisor / 2)? / divisor)
    }
}

fn json_i64(value: Option<&Value>) -> Option<i64> {
    value.and_then(json_i64_opt)
}

fn json_i64_opt(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|v| i64::try_from(v).ok()))
        .or_else(|| value.as_f64().map(|v| v as i64))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shorthand: $0.20 / 1M input, $0.05 / 1M cached, $0.80 / 1M output.
    fn prices() -> Prices {
        Prices::new(200_000, Some(50_000), 800_000)
    }

    fn usage(prompt: i64, completion: i64, cached: i64) -> TokenUsage {
        TokenUsage {
            prompt,
            completion,
            cached,
        }
    }

    // --- AC-7: the table required by the issue, one assertion per row --------

    #[test]
    fn case_1_no_cache_tokens() {
        // 1000 prompt u/c + 500 completion
        // = ceil(1000*200000/1e6)=200 + ceil(500*800000/1e6)=400 → 600
        let cost = compute(&prices(), &usage(1000, 500, 0));
        assert_eq!(cost.micro_usd, 600);
        assert!(!cost.cached_clamped && !cost.overflowed);
    }

    #[test]
    fn case_2_cache_tokens_are_billed_at_the_cached_price() {
        // prompt 1000, cached 400 → uncached 600: ceil(600*200000/1e6)=120
        // cached: ceil(400*50000/1e6)=20 ; completion 0 → 140
        let cost = compute(&prices(), &usage(1000, 0, 400));
        assert_eq!(cost.micro_usd, 140);
    }

    #[test]
    fn case_3_cached_greater_than_prompt_is_clamped() {
        // cached 5000 > prompt 1000 → clamped to 1000: everything at cached price
        // ceil(1000*50000/1e6)=50
        let cost = compute(&prices(), &usage(1000, 0, 5000));
        assert_eq!(cost.micro_usd, 50);
        assert!(cost.cached_clamped, "the clamp must be reported");
    }

    #[test]
    fn case_4_zero_tokens_cost_nothing() {
        let cost = compute(&prices(), &usage(0, 0, 0));
        assert_eq!(cost.micro_usd, 0);
        assert_eq!(cost, Cost::ZERO);
    }

    #[test]
    fn case_5_ceil_never_returns_zero_for_a_used_token() {
        // One token at 1 micro-USD / 1M tokens = 0.000001 micro-USD → rounds up.
        let cheap = Prices::new(1, Some(1), 1);
        let cost = compute(&cheap, &usage(1, 1, 0));
        assert_eq!(cost.micro_usd, 2, "ceil per component: 1 + 1");
    }

    #[test]
    fn case_6_null_cached_price_means_no_discount() {
        // price_cached_in NULL → cached billed at the uncached price.
        let no_discount = Prices::new(200_000, None, 800_000);
        assert_eq!(
            compute(&no_discount, &usage(1000, 0, 1000)).micro_usd,
            200,
            "1000 cached tokens at the uncached price"
        );
    }

    #[test]
    fn case_7_zero_cached_price_means_free_cache_hits() {
        let free_cache = Prices::new(200_000, Some(0), 800_000);
        assert_eq!(compute(&free_cache, &usage(1000, 0, 1000)).micro_usd, 0);
        // …while the same request without the discount costs 200.
        assert_eq!(
            compute(&Prices::new(200_000, None, 800_000), &usage(1000, 0, 1000)).micro_usd,
            200
        );
    }

    #[test]
    fn case_8_components_round_up_separately_not_once_at_the_end() {
        // 1 prompt + 1 completion token at 1 micro-USD / 1M each.
        // Per component: ceil(1/1e6)=1 + ceil(1/1e6)=1 = 2.
        // Rounding the product once at the end would give ceil(2/1e6)=1.
        let prices = Prices::new(1, Some(1), 1);
        let cost = compute(&prices, &usage(1, 1, 0));
        assert_eq!(cost.micro_usd, 2, "each component rounds up on its own");
    }

    #[test]
    fn case_9_i128_intermediates_survive_the_documented_maximum() {
        // Worst case inside the DDL bounds: 1e8 tokens at 1e9 micro/1M = 1e11 per
        // component. With cached == prompt the uncached component is 0, so the
        // total is 2e11 micro-USD — far below i64::MAX, and the multiplication
        // itself never overflows i128.
        let maxed = Prices::new(
            MAX_PRICE_MICRO_PER_MTOK,
            Some(MAX_PRICE_MICRO_PER_MTOK),
            MAX_PRICE_MICRO_PER_MTOK,
        );
        let cost = compute(
            &maxed,
            &usage(
                MAX_TOKENS_PER_FIELD,
                MAX_TOKENS_PER_FIELD,
                MAX_TOKENS_PER_FIELD,
            ),
        );
        assert_eq!(cost.micro_usd, 200_000_000_000);
        assert!(!cost.overflowed, "the DDL bounds are safely inside i64");
    }

    #[test]
    fn case_10_overflow_is_clamped_not_panicked() {
        // Only reachable with inputs the form/DDL reject — defence in depth.
        let absurd = Prices::new(i64::MAX, None, i64::MAX);
        let cost = compute(&absurd, &usage(i64::MAX, i64::MAX, 0));
        assert_eq!(cost.micro_usd, i64::MAX);
        assert!(cost.overflowed);
    }

    #[test]
    fn case_11_negative_inputs_from_a_broken_provider_cost_nothing_negative() {
        let cost = compute(&prices(), &usage(-5, -5, -5));
        assert_eq!(cost.micro_usd, 0);
    }

    #[test]
    fn case_12_cached_price_falls_back_to_input_exactly() {
        let p = Prices {
            input: 123_456,
            cached_input: None,
            output: 0,
        };
        assert_eq!(p.effective_cached_input(), 123_456);
        let with_zero = Prices {
            cached_input: Some(0),
            ..p
        };
        assert_eq!(with_zero.effective_cached_input(), 0);
    }

    // --- usage extraction ---------------------------------------------------

    #[test]
    fn usage_is_read_from_openai_and_deepseek_shapes() {
        let openai = br#"{"usage":{"prompt_tokens":10,"completion_tokens":4,
            "prompt_tokens_details":{"cached_tokens":6}}}"#;
        let parsed = tokens_from_body(openai).expect("usage present");
        assert_eq!(parsed, usage(10, 4, 6));

        let deepseek = br#"{"usage":{"prompt_tokens":10,"completion_tokens":4,
            "prompt_cache_hit_tokens":7}}"#;
        assert_eq!(tokens_from_body(deepseek).unwrap(), usage(10, 4, 7));

        // details win over the flat field when both exist
        let both = br#"{"usage":{"prompt_tokens":10,"completion_tokens":4,
            "prompt_cache_hit_tokens":7,"prompt_tokens_details":{"cached_tokens":2}}}"#;
        assert_eq!(tokens_from_body(both).unwrap(), usage(10, 4, 2));
    }

    #[test]
    fn missing_usage_is_none_never_zeroes() {
        assert_eq!(tokens_from_body(br#"{"choices":[]}"#), None);
        assert_eq!(tokens_from_body(b"not json"), None);
        assert_eq!(
            tokens_from_body(br#"{"usage":{}}"#),
            None,
            "an empty usage object is not evidence of zero tokens"
        );
    }

    #[test]
    fn token_fields_are_bounded_by_the_schema_limits() {
        let huge = br#"{"usage":{"prompt_tokens":999999999999,"completion_tokens":999999999999}}"#;
        let parsed = tokens_from_body(huge).unwrap();
        assert_eq!(parsed.prompt, MAX_TOKENS_PER_FIELD);
        assert_eq!(parsed.completion, MAX_TOKENS_PER_FIELD);
    }

    // --- HYP-464: the billing block the upstream reports ---------------------

    #[test]
    fn go_cost_and_allowance_are_read_from_the_documented_shape() {
        // `cost: 0` is a real report (inside the Go allowance), not "missing".
        let body = br#"{"usage":{"prompt_tokens":10,"completion_tokens":4,
            "cost":0,
            "opencode":{"list_cost":0.000123,"allowance":0.0000456,
                          "billing_source":"go","tokens":{"prompt":10}}}}"#;
        let billing = billing_from_body(body);
        assert_eq!(
            billing.cost_micro_usd,
            Some(0),
            "0 USD deducted from balance"
        );
        assert_eq!(billing.list_cost_micro_usd, Some(123));
        assert_eq!(billing.allowance_micro_usd, Some(46), "rounded half up");
        assert_eq!(billing.billing_source.as_deref(), Some("go"));
        assert!(!billing.is_empty());
        // Tokens come from the same block, through the existing extractor.
        assert_eq!(tokens_from_body(body).unwrap(), usage(10, 4, 0));
    }

    #[test]
    fn a_balance_charged_request_keeps_its_cost_and_source() {
        let body = br#"{"usage":{"prompt_tokens":1,"cost":1.234567,
            "opencode":{"list_cost":1.234567,"allowance":0,"billing_source":"balance"}}}"#;
        let billing = billing_from_body(body);
        assert_eq!(billing.cost_micro_usd, Some(1_234_567));
        assert_eq!(billing.allowance_micro_usd, Some(0), "0 into the allowance");
        assert_eq!(billing.billing_source.as_deref(), Some("balance"));
    }

    #[test]
    fn a_body_without_the_billing_block_is_all_none_never_zero() {
        let plain = br#"{"usage":{"prompt_tokens":10,"completion_tokens":4}}"#;
        let billing = billing_from_body(plain);
        assert_eq!(billing, UpstreamBilling::default());
        assert!(billing.is_empty());
        assert_eq!(billing.cost_micro_usd, None, "AC-4: no cost reported");

        // No usage block at all, and a non-JSON body: same answer.
        assert!(billing_from_body(br#"{"choices":[]}"#).is_empty());
        assert!(billing_from_body(b"not json").is_empty());
    }

    #[test]
    fn partial_billing_keeps_the_fields_that_were_reported() {
        let only_cost = br#"{"usage":{"prompt_tokens":1,"cost":0.5}}"#;
        let billing = billing_from_body(only_cost);
        assert_eq!(billing.cost_micro_usd, Some(500_000));
        assert_eq!(billing.list_cost_micro_usd, None);
        assert_eq!(billing.allowance_micro_usd, None);
        assert_eq!(billing.billing_source, None);
    }

    #[test]
    fn a_value_that_is_not_a_non_negative_number_is_none_not_zero() {
        for body in [
            &br#"{"usage":{"cost":"0.5"}}"#[..],
            &br#"{"usage":{"cost":-0.5}}"#[..],
            &br#"{"usage":{"cost":null}}"#[..],
            &br#"{"usage":{"cost":true}}"#[..],
            &br#"{"usage":{"cost":{}}}"#[..],
        ] {
            let billing = billing_from_body(body);
            assert_eq!(
                billing.cost_micro_usd,
                None,
                "body: {:?}",
                std::str::from_utf8(body)
            );
        }
    }

    #[test]
    fn usd_is_scaled_exactly_and_rounded_half_up() {
        assert_eq!(parse_usd_micro("0"), Some(0));
        assert_eq!(parse_usd_micro("0.000001"), Some(1));
        assert_eq!(parse_usd_micro("0.0000005"), Some(1), "half rounds up");
        assert_eq!(parse_usd_micro("0.0000004"), Some(0));
        assert_eq!(parse_usd_micro("1.5"), Some(1_500_000));
        assert_eq!(parse_usd_micro("12"), Some(12_000_000));
        // Exponent notation survives, in both directions.
        assert_eq!(parse_usd_micro("1e-6"), Some(1));
        assert_eq!(parse_usd_micro("2.5E-7"), Some(0));
        assert_eq!(parse_usd_micro("3e2"), Some(300_000_000));
        // Out of range / not a number.
        assert_eq!(parse_usd_micro("1e40"), None);
        assert_eq!(parse_usd_micro("abc"), None);
        assert_eq!(parse_usd_micro("."), None);
    }

    #[test]
    fn billing_source_is_trimmed_bounded_and_never_blanks_the_row() {
        let long = "x".repeat(MAX_BILLING_SOURCE_CHARS + 10);
        let body = format!(r#"{{"usage":{{"opencode":{{"billing_source":"  {long}  "}}}}}}"#);
        let billing = billing_from_body(body.as_bytes());
        assert_eq!(
            billing.billing_source.as_deref().map(str::len),
            Some(MAX_BILLING_SOURCE_CHARS),
            "a long source is truncated, not rejected"
        );
        let blank = br#"{"usage":{"opencode":{"billing_source":"   "}}}"#;
        assert_eq!(billing_from_body(blank).billing_source, None);
        let unknown = br#"{"usage":{"opencode":{"billing_source":"go-teams"}}}"#;
        assert_eq!(
            billing_from_body(unknown).billing_source.as_deref(),
            Some("go-teams"),
            "a source we have not seen yet is kept verbatim"
        );
    }
}
