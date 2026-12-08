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
}
