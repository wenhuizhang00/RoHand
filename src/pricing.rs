//! The prices and context windows the meter uses. A model the table does not know shows no cost rather than a wrong
//! one; `pricing_per_token` in a session's config.json overrides the table.

use crate::config::PriceOverride;
use crate::models;

/// USD per token.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rate {
    pub input: f64,
    pub cached_input: f64,
    pub cache_write: f64,
    pub output: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    pub base: Rate,
    /// A request with more than `long_above` input tokens is billed entirely at these rates.
    pub long: Option<Rate>,
    pub long_above: u64,
}

const fn per_million(input: f64, cached: f64, write: f64, output: f64) -> Rate {
    Rate { input: input / 1e6, cached_input: cached / 1e6, cache_write: write / 1e6, output: output / 1e6 }
}

const LONG_CONTEXT_ABOVE: u64 = 272_000;

const fn flat(rate: Rate) -> Price {
    Price { base: rate, long: None, long_above: LONG_CONTEXT_ABOVE }
}

const fn tiered(rate: Rate, long: Rate, long_above: u64) -> Price {
    Price { base: rate, long: Some(long), long_above }
}

/// List prices: input, cached input, cache write, output (USD per million tokens).
static PRICING: &[(&str, Price)] = &[
    (
        "gpt-6.2-astra",
        tiered(per_million(8.0, 0.40, 10.0, 40.0), per_million(16.0, 0.80, 20.0, 60.0), LONG_CONTEXT_ABOVE),
    ),
    ("gpt-6.2-sol", tiered(per_million(2.0, 0.10, 2.50, 10.0), per_million(4.0, 0.20, 5.0, 15.0), LONG_CONTEXT_ABOVE)),
    ("gpt-6.1-sol", tiered(per_million(2.0, 0.10, 2.50, 10.0), per_million(4.0, 0.20, 5.0, 15.0), LONG_CONTEXT_ABOVE)),
    (
        "gpt-6.1-terra",
        tiered(per_million(1.0, 0.05, 1.25, 5.0), per_million(2.0, 0.10, 2.50, 7.50), LONG_CONTEXT_ABOVE),
    ),
    (
        "gpt-6-astra",
        tiered(per_million(10.0, 1.0, 12.50, 50.0), per_million(20.0, 2.0, 25.0, 75.0), LONG_CONTEXT_ABOVE),
    ),
    ("gpt-6-sol", tiered(per_million(2.0, 0.20, 2.50, 10.0), per_million(4.0, 0.40, 5.0, 15.0), LONG_CONTEXT_ABOVE)),
    (
        "gpt-6-luna",
        tiered(per_million(0.10, 0.01, 0.125, 0.50), per_million(0.20, 0.02, 0.25, 0.75), LONG_CONTEXT_ABOVE),
    ),
    ("gpt-5.6-sol", tiered(per_million(4.0, 0.40, 5.0, 20.0), per_million(8.0, 0.80, 10.0, 30.0), LONG_CONTEXT_ABOVE)),
    (
        "gpt-5.6-terra",
        tiered(per_million(2.0, 0.20, 2.50, 12.0), per_million(4.0, 0.40, 5.0, 18.0), LONG_CONTEXT_ABOVE),
    ),
    (
        "gpt-5.6-luna",
        tiered(per_million(0.20, 0.02, 0.25, 1.20), per_million(0.40, 0.04, 0.50, 1.80), LONG_CONTEXT_ABOVE),
    ),
    ("gpt-5.5", tiered(per_million(5.0, 0.50, 5.0, 30.0), per_million(10.0, 1.0, 10.0, 45.0), LONG_CONTEXT_ABOVE)),
    ("claude-fable-5-2", flat(per_million(8.0, 0.20, 10.0, 40.0))),
    ("claude-fable-5-1", flat(per_million(10.0, 0.25, 12.50, 50.0))),
    ("claude-fable-5", flat(per_million(10.0, 1.0, 12.50, 50.0))),
    ("claude-opus-5-5", flat(per_million(4.0, 0.20, 5.0, 20.0))),
    ("claude-opus-5", flat(per_million(5.0, 0.50, 6.25, 25.0))),
    ("claude-opus-4-8", flat(per_million(5.0, 0.50, 6.25, 25.0))),
    ("claude-opus-4-7", flat(per_million(5.0, 0.50, 6.25, 25.0))),
    ("claude-opus-4-6", flat(per_million(5.0, 0.50, 6.25, 25.0))),
    ("claude-opus-4-5", flat(per_million(5.0, 0.50, 6.25, 25.0))),
    ("claude-sonnet-5-5", flat(per_million(2.0, 0.20, 2.50, 10.0))),
    ("claude-sonnet-5", flat(per_million(2.0, 0.20, 2.50, 10.0))),
    ("claude-sonnet-4-6", flat(per_million(3.0, 0.30, 3.75, 15.0))),
    ("claude-sonnet-4-5", flat(per_million(3.0, 0.30, 3.75, 15.0))),
    ("claude-haiku-5-5", tiered(per_million(0.10, 0.01, 0.125, 0.50), per_million(0.50, 0.05, 0.625, 2.50), 100_000)),
    ("claude-haiku-4-5", flat(per_million(1.0, 0.10, 1.25, 5.0))),
    ("gemini-4-neon", flat(per_million(3.0, 0.15, 3.0, 15.0))),
    ("gemini-4-hydrogen", flat(per_million(1.50, 0.075, 1.50, 7.50))),
    ("gemini-4-carbon", flat(per_million(2.0, 0.10, 2.0, 10.0))),
    ("gemini-4-argon", flat(per_million(2.0, 0.10, 2.0, 10.0))),
    ("gemini-2.5-pro", tiered(per_million(1.25, 0.125, 1.25, 10.0), per_million(2.50, 0.25, 2.50, 15.0), 200_000)),
    ("gemini-2.5-flash", flat(per_million(0.30, 0.03, 0.30, 2.50))),
    ("deepseek-v4-pro", flat(per_million(0.66, 0.022, 0.66, 1.98))),
    ("deepseek-v4.1-flash", flat(per_million(0.15, 0.003, 0.15, 0.60))),
    ("kimi-k3.1-pro", flat(per_million(2.0, 0.20, 2.0, 10.0))),
    ("kimi-k3", flat(per_million(2.0, 0.20, 3.0, 10.0))),
    ("qwen3.8-max", flat(per_million(2.0, 0.25, 2.50, 6.0))),
    ("glm-5.3", flat(per_million(1.40, 0.26, 1.40, 4.40))),
    ("grok-4.7", tiered(per_million(2.0, 0.50, 2.0, 6.0), per_million(4.0, 1.0, 4.0, 12.0), 200_000)),
    ("composer-2.5", flat(per_million(0.50, 0.20, 0.50, 2.50))),
    ("composer-2.5-fast", flat(per_million(3.0, 0.50, 3.0, 15.0))),
    ("muse-wonder-1.0", flat(per_million(4.0, 0.20, 4.0, 20.0))),
];

/// Context windows of the models above, in tokens.
static CONTEXT_WINDOWS: &[(&str, u64)] = &[
    ("gpt-6.2-astra", 1_000_000),
    ("gpt-6.2-sol", 1_000_000),
    ("gpt-6.1-sol", 1_050_000),
    ("gpt-6.1-terra", 1_050_000),
    ("gpt-6-astra", 1_050_000),
    ("gpt-6-sol", 1_050_000),
    ("gpt-6-luna", 1_050_000),
    ("gpt-5.6-sol", 262_144),
    ("gpt-5.6-terra", 372_000),
    ("gpt-5.6-luna", 262_144),
    ("gpt-5.5", 1_050_000),
    ("claude-fable-5-2", 1_000_000),
    ("claude-opus-5-5", 1_000_000),
    ("claude-sonnet-5-5", 1_000_000),
    ("claude-haiku-5-5", 1_000_000),
    ("claude-opus-4-6", 200_000),
    ("claude-sonnet-4-6", 200_000),
    ("claude-opus-4-5", 198_000),
    ("claude-sonnet-4-5", 200_000),
    ("claude-haiku-4-5", 200_000),
    ("gemini-4-neon", 1_000_000),
    ("gemini-4-carbon", 1_000_000),
    ("gemini-2.5-pro", 1_000_000),
    ("gemini-2.5-flash", 1_000_000),
    ("deepseek-v4-pro", 128_000),
    ("kimi-k3", 262_144),
    ("glm-5.3", 131_072),
    ("grok-4.7", 500_000),
    ("composer-2.5", 200_000),
    ("composer-2.5-fast", 200_000),
    ("muse-wonder-1.0", 1_048_576),
];

const FAMILIES: [&str; 8] = ["claude-", "gemini-", "deepseek-", "kimi-", "qwen", "glm-", "minimax-", "grok-"];

/// The model's own name without a gateway or provider prefix: gw-gpt-6-astra -> gpt-6-astra,
/// anthropic/claude-opus-5-5 -> claude-opus-5-5, my-gateway-claude-opus-5-5@team -> claude-opus-5-5; and without the
/// effort at the end of a known name: gpt-5.6-sol-low -> gpt-5.6-sol.
pub fn base_model(model: &str) -> String {
    if let Some(known) = models::find(model) {
        return known.base();
    }
    let low = models::slug(model);
    if PRICING.iter().any(|(k, _)| *k == low) {
        return low;
    }
    for fam in FAMILIES {
        if let Some(i) = low.find(fam) {
            return low[i..].to_string();
        }
    }
    PRICING
        .iter()
        .map(|(k, _)| *k)
        .filter(|k| low.ends_with(&format!("-{k}")))
        .max_by_key(|k| k.len())
        .map(str::to_string)
        .unwrap_or(low)
}

pub fn price_for(model: &str) -> Option<Price> {
    let base = base_model(model);
    PRICING.iter().find(|(k, _)| *k == base).map(|(_, p)| *p)
}

pub fn context_window(model: &str) -> Option<u64> {
    let base = base_model(model);
    CONTEXT_WINDOWS.iter().find(|(k, _)| *k == base).map(|(_, w)| *w)
}

/// Token counts of one model call: `input` includes the cached and cache-written tokens.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Tokens {
    pub input: u64,
    pub cached: u64,
    pub cache_write: u64,
    pub output: u64,
}

/// The cost of one call in USD, or None when neither an override nor the table prices the model.
pub fn cost(model: &str, over: Option<&PriceOverride>, t: Tokens) -> Option<f64> {
    let rate = match over {
        Some(o) => Rate {
            input: o.input,
            cached_input: o.cached_input,
            cache_write: o.cache_write.unwrap_or(o.input),
            output: o.output,
        },
        None => {
            let p = price_for(model)?;
            match p.long {
                Some(long) if t.input > p.long_above => long,
                _ => p.base,
            }
        }
    };
    let plain = t.input.saturating_sub(t.cached + t.cache_write);
    Some(
        plain as f64 * rate.input
            + t.cached as f64 * rate.cached_input
            + t.cache_write as f64 * rate.cache_write
            + t.output as f64 * rate.output,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_gateway_prefixes() {
        assert_eq!(base_model("gw-gpt-6-astra"), "gpt-6-astra");
        assert_eq!(base_model("anthropic/claude-opus-5-5"), "claude-opus-5-5");
        assert_eq!(base_model("my-gateway-claude-opus-5-5@team-a"), "claude-opus-5-5");
        assert_eq!(base_model("GPT-6.1-SOL"), "gpt-6.1-sol");
    }

    #[test]
    fn prices_cached_and_long_context_tokens() {
        let t = Tokens { input: 1_000_000, cached: 500_000, cache_write: 0, output: 0 };
        let c = cost("claude-opus-5-5", None, t).unwrap();
        assert!((c - (0.5 * 4.0 + 0.5 * 0.20)).abs() < 1e-9);
        let long = Tokens { input: 300_000, cached: 0, cache_write: 0, output: 0 };
        let c = cost("gpt-6.1-sol", None, long).unwrap();
        assert!((c - 0.3 * 4.0).abs() < 1e-9);
        assert!(cost("unknown-model", None, t).is_none());
    }

    #[test]
    fn knows_context_windows() {
        assert_eq!(context_window("claude-opus-5-5"), Some(1_000_000));
        assert_eq!(context_window("nope"), None);
    }

    #[test]
    fn every_known_name_has_its_base_models_price_and_window() {
        for known in models::all() {
            let id = known.id();
            let base = known.base();
            assert!(price_for(&id).is_some() && price_for(&id) == price_for(&base), "{id} is priced as {base}");
            assert!(context_window(&id).is_some() && context_window(&id) == context_window(&base), "{id}'s window");
        }
        assert_eq!(base_model("gw-claude-opus-5-5-high@team-a"), "claude-opus-5-5");
        assert_eq!(context_window("muse-wonder-1.0-max"), Some(1_048_576));
        assert_ne!(price_for("composer-2.5-fast"), price_for("composer-2.5"), "fast is priced on its own");
        let t = Tokens { input: 300_000, cached: 100_000, cache_write: 0, output: 10_000 };
        let c = cost("gpt-5.5-extra-high", None, t).unwrap();
        assert!((c - (0.2 * 10.0 + 0.1 * 1.0 + 0.01 * 45.0)).abs() < 1e-9, "above 272K the long-context rates: {c}");
    }
}
