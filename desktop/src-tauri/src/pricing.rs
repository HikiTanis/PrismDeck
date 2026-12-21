//! Offline USD-per-million-token prices from Agent Speed, CC Switch and models.dev.
//! Exact supplier prices take precedence on third-party routes. The publisher
//! catalog supplies historical periods, cache lifetimes and fast-mode schedules.
use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, Timelike, Utc};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::HashMap, sync::LazyLock};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rates {
    input: f64,
    cached_input: Option<f64>,
    cache_write: Option<f64>,
    cache_write1h: Option<f64>,
    cache_write12h: Option<f64>,
    output: f64,
}

#[derive(Deserialize)]
struct Tier {
    above: u64,
    #[serde(flatten)]
    rates: Rates,
}

#[derive(Deserialize)]
struct Schedule {
    prices: Option<Rates>,
    #[serde(default)]
    tiers: Vec<Tier>,
}

impl Schedule {
    fn rates(&self, input: u64) -> Option<&Rates> {
        self.tiers
            .iter()
            .rev()
            .find(|t| input > t.above)
            .map(|t| &t.rates)
            .or(self.prices.as_ref())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OffPeak {
    peak_utc: Vec<String>,
    peak_weekdays: Vec<u32>,
    off_peak_dates: Vec<NaiveDate>,
    #[serde(flatten)]
    schedule: Schedule,
}

impl OffPeak {
    fn applies(&self, at: DateTime<Utc>) -> bool {
        if self.off_peak_dates.contains(&at.date_naive())
            || !self
                .peak_weekdays
                .contains(&at.weekday().number_from_monday())
        {
            return true;
        }
        let time = format!("{:02}:{:02}", at.hour(), at.minute());
        !self
            .peak_utc
            .iter()
            .filter_map(|w| w.split_once('-'))
            .any(|(start, end)| start <= time.as_str() && time.as_str() < end)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TimedSchedule {
    #[serde(flatten)]
    base: Schedule,
    off_peak: Option<OffPeak>,
}

#[derive(Deserialize)]
struct Period {
    #[serde(default, deserialize_with = "period_boundary")]
    from: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "period_boundary")]
    to: Option<DateTime<Utc>>,
    #[serde(flatten)]
    schedule: TimedSchedule,
}

fn period_boundary<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<DateTime<Utc>>, D::Error> {
    let value = String::deserialize(d)?;
    NaiveDate::parse_from_str(&value, "%Y-%m-%d")
        .map(|day| day.and_time(chrono::NaiveTime::MIN))
        .or_else(|_| NaiveDateTime::parse_from_str(&value, "%Y-%m-%dT%H:%MZ"))
        .map(|at| Some(at.and_utc()))
        .map_err(serde::de::Error::custom)
}

#[derive(Deserialize)]
struct Model {
    id: String,
    provider: String,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    free: bool,
    fast: Option<Schedule>,
    #[serde(flatten)]
    schedule: TimedSchedule,
    #[serde(default)]
    periods: Vec<Period>,
}

impl Model {
    fn schedule(&self, ctx: PriceContext, fast_suffix: bool) -> Option<&Schedule> {
        if fast_suffix || ctx.fast {
            return self.fast.as_ref();
        }
        if self.periods.is_empty() && self.schedule.off_peak.is_none() {
            return Some(&self.schedule.base);
        }
        let Some(at) = ctx.at_ms.and_then(DateTime::from_timestamp_millis) else {
            return Some(&self.schedule.base);
        };
        let schedule = self
            .periods
            .iter()
            .find(|p| p.from.is_none_or(|d| at >= d) && p.to.is_none_or(|d| at < d))
            .map_or(&self.schedule, |p| &p.schedule);
        Some(
            schedule
                .off_peak
                .as_ref()
                .filter(|r| r.applies(at))
                .map_or(&schedule.base, |r| &r.schedule),
        )
    }
}

#[derive(Deserialize)]
struct Modifiers {
    prefix: String,
    suffixes: Vec<String>,
}
#[derive(Deserialize)]
struct Rewrite {
    prefix: String,
    to: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rules {
    bedrock_regions: Vec<String>,
    bedrock_vendors: Vec<String>,
    free_providers: Vec<String>,
    free_suffixes: Vec<String>,
    fast_suffixes: Vec<String>,
    cloud_suffixes: Vec<String>,
    variant_suffixes: Vec<String>,
    date_suffix_prefixes: Vec<String>,
    dot_hyphen_prefixes: Vec<String>,
    modifier_suffixes: Vec<Modifiers>,
    rewrites: Vec<Rewrite>,
}

#[derive(Deserialize)]
struct Catalog {
    version: u32,
    models: Vec<Model>,
    normalize: Rules,
    #[serde(skip)]
    by_name: HashMap<String, usize>,
}
const PRICES_DATA: &str = include_str!("../pricing/prices.json");
static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    let mut book: Catalog = serde_json::from_str(PRICES_DATA)
        .expect("bundled price catalog");
    for (i, model) in book.models.iter().enumerate() {
        for name in std::iter::once(&model.id).chain(&model.aliases) {
            book.by_name.insert(name.to_ascii_lowercase(), i);
        }
    }
    book
});

#[derive(Deserialize)]
struct Supplement {
    schedules: Vec<Schedule>,
    providers: HashMap<String, HashMap<String, usize>>,
    defaults: HashMap<String, usize>,
}

impl Supplement {
    fn default_for(&self, raw: &str) -> Option<&usize> {
        let id = raw.trim_end_matches("[1m]").trim_end();
        self.defaults.get(id).or_else(|| {
            let (_, model) = id.split_once('/')?;
            self.defaults.get(model)
        })
    }
}

const SUPPLEMENT_DATA: &str = include_str!("../pricing/supplement.json");
static SUPPLEMENT: LazyLock<Supplement> = LazyLock::new(|| {
    serde_json::from_str(SUPPLEMENT_DATA).expect("bundled CC Switch/model catalog")
});

pub fn catalog_version() -> &'static str {
    use sha2::{Digest, Sha256};
    static REVISION: LazyLock<String> = LazyLock::new(|| {
        let mut hasher = Sha256::new();
        hasher.update(PRICES_DATA.as_bytes());
        hasher.update(b"\0");
        hasher.update(SUPPLEMENT_DATA.as_bytes());
        let fingerprint = hasher.finalize();
        format!("{}-{fingerprint:x}", CATALOG.version)
    });
    &REVISION
}

fn strip_suffix<'a>(name: &'a str, suffixes: &[String]) -> Option<&'a str> {
    suffixes.iter().find_map(|s| name.strip_suffix(s.as_str()))
}

enum Resolution<'a> {
    Free,
    Model(&'a Model, bool),
}

impl Catalog {
    fn resolve(&self, raw: &str, provider: Option<&str>) -> Option<Resolution<'_>> {
        let rules = &self.normalize;
        let raw = raw.trim();
        let mut key = raw.to_ascii_lowercase();
        if let Some((name, _)) = key.strip_suffix(']').and_then(|s| s.rsplit_once('[')) {
            key.truncate(name.trim_end().len());
        }
        if strip_suffix(&key, &rules.cloud_suffixes).is_none()
            && provider.is_some_and(|s| {
                rules
                    .free_providers
                    .iter()
                    .any(|p| s.eq_ignore_ascii_case(p))
            })
        {
            return Some(Resolution::Free);
        }
        let mut fast = false;
        loop {
            if let Some(&i) = self.by_name.get(&key) {
                return Some(Resolution::Model(&self.models[i], fast));
            }
            if let Some((_, leaf)) = key.rsplit_once('/') {
                key = leaf.to_owned();
                continue;
            }
            if strip_suffix(&key, &rules.free_suffixes).is_some() {
                return Some(Resolution::Free);
            }
            if let Some((prefix, rest)) = key.split_once('.') {
                if rules.bedrock_regions.iter().any(|r| r == prefix)
                    && rest
                        .split_once('.')
                        .is_some_and(|(v, _)| rules.bedrock_vendors.iter().any(|name| name == v))
                {
                    key = rest.to_owned();
                    continue;
                }
                if rules.bedrock_vendors.iter().any(|v| v == prefix) {
                    let base = rest
                        .rsplit_once("-v")
                        .filter(|(_, rev)| {
                            let (major, minor) = rev.split_once(':').unwrap_or((rev, "0"));
                            [major, minor]
                                .iter()
                                .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                        })
                        .map_or(rest, |(base, _)| base);
                    key = base.to_owned();
                    continue;
                }
            }
            if let Some((base, tag)) = key.rsplit_once('@') {
                key = if tag.len() == 8 && tag.bytes().all(|b| b.is_ascii_digit()) {
                    format!("{base}-{tag}")
                } else {
                    base.to_owned()
                };
                continue;
            }
            if let Some(base) = strip_suffix(&key, &rules.fast_suffixes) {
                fast = true;
                key.truncate(base.len());
                continue;
            }
            let suffix_free = strip_suffix(&key, &rules.variant_suffixes).or_else(|| {
                rules
                    .modifier_suffixes
                    .iter()
                    .filter(|rule| key.starts_with(&rule.prefix))
                    .find_map(|rule| strip_suffix(&key, &rule.suffixes))
            });
            if let Some(base) = suffix_free {
                key.truncate(base.len());
                continue;
            }
            if rules
                .date_suffix_prefixes
                .iter()
                .any(|p| key.starts_with(p))
            {
                if let Some((base, date)) = key.rsplit_once('-') {
                    if date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()) {
                        key.truncate(base.len());
                        continue;
                    }
                }
            }
            if let Some(alt) = rules
                .rewrites
                .iter()
                .find_map(|r| key.strip_prefix(&r.prefix).map(|s| format!("{}{s}", r.to)))
            {
                key = alt;
                continue;
            }
            if key.contains('.') && rules.dot_hyphen_prefixes.iter().any(|p| key.starts_with(p)) {
                key = key.replace('.', "-");
                continue;
            }
            return None;
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct PriceContext<'a> {
    pub at_ms: Option<i64>,
    pub provider: Option<&'a str>,
    fast: bool,
    write_1h: u64,
    retention_12h: bool,
}

impl<'a> PriceContext<'a> {
    pub fn at(at_ms: Option<i64>) -> Self {
        Self {
            at_ms,
            ..Self::default()
        }
    }
    pub fn with_provider(mut self, provider: Option<&'a str>) -> Self {
        self.provider = provider;
        self
    }
    pub fn codex(at_ms: Option<i64>, provider: Option<&'a str>, payload: &Value) -> Self {
        // Only the request record can confirm Fast mode. A session preference can
        // differ from the tier actually used for an individual response.
        Self {
            at_ms,
            provider,
            fast: matches!(payload["service_tier"].as_str(), Some("fast" | "priority")),
            retention_12h: payload["prompt_cache_retention"] == "12h",
            ..Self::default()
        }
    }
    pub fn claude(at_ms: Option<i64>, usage: &Value) -> Self {
        Self {
            at_ms,
            fast: usage["speed"].as_str() == Some("fast"),
            write_1h: usage
                .pointer("/cache_creation/ephemeral_1h_input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            ..Self::default()
        }
    }
}

pub fn estimate_cost_and_cache_savings_usd(
    model: &str,
    input: u64,
    output: u64,
    read: u64,
    write: u64,
    ctx: PriceContext,
) -> Option<(f64, f64)> {
    // NInfer's local endpoint can also appear as a bare model ID in Gemini CLI.
    if (model.eq_ignore_ascii_case("ninfer-local")
        || model.eq_ignore_ascii_case("ninfer/ninfer-local"))
        && ctx
            .provider
            .is_none_or(|p| p.eq_ignore_ascii_case("ninfer") || p.eq_ignore_ascii_case("local"))
    {
        return Some((0.0, 0.0));
    }
    let resolved = CATALOG.resolve(model, ctx.provider);
    if matches!(resolved, Some(Resolution::Free)) {
        return Some((0.0, 0.0));
    }
    let name = model.trim().to_ascii_lowercase();
    let route = ctx.provider.map(str::to_ascii_lowercase);
    let explicit = route
        .as_deref()
        .and_then(|p| {
            SUPPLEMENT
                .providers
                .get(p)
                .and_then(|entries| entries.get(&name))
                .map(|i| (p, i))
        })
        .or_else(|| {
            let (p, id) = name.split_once('/')?;
            Some((p, SUPPLEMENT.providers.get(p)?.get(id)?))
        });
    let canonical_rate = match resolved {
        Some(Resolution::Model(m, fast))
            if ctx.fast || explicit.is_none_or(|(provider, _)| provider == m.provider) =>
        {
            if m.free {
                return Some((0.0, 0.0));
            }
            m.schedule(ctx, fast)
        }
        _ => None,
    };
    let schedule = canonical_rate.or_else(|| {
        if ctx.fast {
            return None;
        }
        let index = explicit
            .map(|(_, index)| index)
            .or_else(|| SUPPLEMENT.default_for(&name))?;
        SUPPLEMENT.schedules.get(*index)
    })?;
    let rate = schedule.rates(input)?;
    let write_1h = write.min(ctx.write_1h);
    let write_rate = if ctx.retention_12h {
        rate.cache_write12h.or(rate.cache_write)
    } else {
        rate.cache_write
    }.unwrap_or(rate.input);
    let read_rate = rate.cached_input.unwrap_or(rate.input);
    let fresh = input.saturating_sub(read).saturating_sub(write);
    let micro_usd = fresh as f64 * rate.input
        + read as f64 * read_rate
        + (write - write_1h) as f64 * write_rate
        + write_1h as f64 * rate.cache_write1h.unwrap_or(write_rate)
        + output as f64 * rate.output;
    let saved_micro = if rate.input > read_rate && read > 0 {
        read as f64 * (rate.input - read_rate)
    } else {
        0.0
    };
    Some((micro_usd / 1_000_000.0, saved_micro / 1_000_000.0))
}

pub fn estimate_api_cost_usd(
    model: &str,
    input: u64,
    output: u64,
    read: u64,
    write: u64,
    ctx: PriceContext,
) -> Option<f64> {
    estimate_cost_and_cache_savings_usd(model, input, output, read, write, ctx).map(|(c, _)| c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supplemental_prices_preserve_routes_and_context_tiers() {
        let price = |m, input, provider| {
            estimate_api_cost_usd(
                m,
                input,
                0,
                0,
                0,
                PriceContext::at(None).with_provider(provider),
            )
        };
        assert_eq!(price("grok-4.7-build-fast", 200_000, None), Some(0.8));
        assert_eq!(price("grok-4.7-build-fast", 200_001, None), Some(1.200006));
        assert_eq!(
            price("xai/grok-4.7-build-fast", 200_001, None),
            Some(1.200006)
        );
        assert_eq!(
            price("Qwen/Qwen3.7-Max", 100_000, Some("deepinfra")),
            Some(0.5)
        );
        assert_eq!(
            price("deepinfra/Qwen/Qwen3.7-Max", 160_000, None),
            Some(1.0)
        );
        assert_eq!(
            price("gpt-6.2-astra", 1_000_000, Some("openai")),
            Some(16.0)
        );
        assert_eq!(price("ninfer-local", 500, Some("ninfer")), Some(0.0));
        assert_eq!(price("ninfer-local", 500, Some("unrelated")), None);
        assert_eq!(price("codex-auto-review", 500, None), None);
        for (provider, entries) in &SUPPLEMENT.providers {
            for (id, index) in entries {
                assert!(
                    SUPPLEMENT.schedules[*index].rates(1).is_some(),
                    "{provider}/{id}"
                );
                assert!(price(id, 1, Some(provider)).is_some(), "{provider}/{id}");
            }
        }
    }

    #[test]
    fn catalog_model_examples() {
        let data: Value = serde_json::from_str(include_str!("../pricing/prices.json")).unwrap();
        for row in data["tests"].as_array().unwrap() {
            let name = row["model"].as_str().unwrap_or("");
            let actual = match CATALOG.resolve(name, row["provider"].as_str()) {
                Some(Resolution::Free) => "free".into(),
                Some(Resolution::Model(m, _)) if m.free => "free".into(),
                Some(Resolution::Model(m, true)) if m.fast.is_some() => format!("{} fast", m.id),
                Some(Resolution::Model(m, false)) => m.id.clone(),
                _ => "unknown".into(),
            };
            assert_eq!(actual, row["expect"].as_str().unwrap(), "model {name}");
        }
    }

    #[test]
    fn helium_cache_rates_and_model_variants() {
        let jan12 = DateTime::parse_from_rfc3339("2027-01-12T00:00:00Z").unwrap().timestamp_millis();
        let cost = |model, time| estimate_cost_and_cache_savings_usd(
            model, 1_000_000, 100_000, 800_000, 100_000, PriceContext::at(Some(time)),
        );
        for model in ["gemini-helium", "models/gemini-helium", "Gemini Helium (XHigh)",
                      "google/gemini-helium-tiered-high", "gemini-4-helium-xhigh"] {
            assert_eq!(cost(model, jan12 - 1), Some((1.11, 1.14)), "{model}");
            assert_eq!(cost(model, jan12), Some((1.1475, 1.14)), "{model}");
        }
        assert_eq!(cost("gemini-helium-tiered-preview", jan12), None);
        assert_eq!(cost("gemini-4-hydrogen", jan12 - 1), Some((1.11, 1.14)));
    }

    #[test]
    fn december_prices_respect_provider_and_peak_hours() {
        let price = |id, at: &str, provider| {
            let ms = DateTime::parse_from_rfc3339(at).unwrap().timestamp_millis();
            estimate_api_cost_usd(id, 100_000, 0, 0, 0, PriceContext::at(Some(ms)).with_provider(provider))
        };
        let peak = "2026-12-21T02:00:00Z";
        let off = "2026-12-21T05:00:00Z";
        assert_eq!(price("deepseek-v4.1-flash-1214", peak, None), Some(0.03));
        assert_eq!(price("deepseek-v4.1-flash-1214", off, None), Some(0.015));
        assert_eq!(price("deepseek-v4.1-flash-ultra-fast", off, Some("opencode")), Some(0.12));
        for (model, expected) in [("gemini-helium", 0.15), ("qwen4-max-preview", 0.15),
            ("glm-5.4", 0.14), ("minimax-m4", 0.08), ("minimax-m4-highspeed", 0.16),
            ("claude-opus-5-5", 0.4)] {
            assert_eq!(price(model, peak, None), Some(expected), "{model}");
        }
        let meta = serde_json::json!({"prompt_cache_retention":"12h"});
        assert_eq!(estimate_api_cost_usd("gpt-6.1-terra-healthcare", 100_000, 0, 0, 100_000,
            PriceContext::codex(None, Some("openai"), &meta)), Some(0.25));
    }

    #[test]
    fn astra_63_prices_each_request_at_its_own_context_and_speed() {
        let price = |model, input, meta: Value| {
            estimate_cost_and_cache_savings_usd(
                model, input, 100, 250_000, 10_000,
                PriceContext::codex(None, Some("openai"), &meta),
            )
        };
        let id = "gpt-6.3-astra";
        assert_eq!(price(id, 272_000, Value::Null), Some((0.3, 1.9)));
        assert_eq!(price(id, 272_001, Value::Null), Some((0.598016, 3.8)));
        assert_eq!(price("openai/gpt-6.3-astra-fast", 272_001, Value::Null), Some((1.196032, 7.6)));
        let fast = serde_json::json!({"service_tier":"priority","prompt_cache_retention":"12h"});
        assert_eq!(price(id, 272_000, fast), Some((0.8, 3.8)));
    }

    #[test]
    fn long_context_uses_inclusive_input_and_prices_each_token_class_once() {
        let cost = |input| {
            estimate_api_cost_usd(
                "gpt-6.2-astra",
                input,
                100,
                250_000,
                10_000,
                PriceContext::default(),
            )
        };
        assert_eq!(cost(272_000), Some(0.300000));
        assert_eq!(cost(272_001), Some(0.598016));
        assert_eq!(
            estimate_api_cost_usd("codex-auto-review", 50, 10, 0, 0, PriceContext::default()),
            None
        );
    }

    #[test]
    fn historical_prices_and_claude_one_hour_writes() {
        let cost = |date: &str| {
            let ms = DateTime::parse_from_rfc3339(date)
                .unwrap()
                .timestamp_millis();
            estimate_api_cost_usd("gpt-5.6-sol", 1000, 0, 0, 0, PriceContext::at(Some(ms)))
        };
        assert_eq!(cost("2026-08-20T23:59:59Z"), Some(0.005));
        assert_eq!(cost("2026-08-21T00:00:00Z"), Some(0.004));
        let usage =
            serde_json::json!({"speed":"fast", "cache_creation":{"ephemeral_1h_input_tokens":100}});
        assert_eq!(
            estimate_api_cost_usd(
                "claude-opus-5-5",
                250,
                0,
                0,
                250,
                PriceContext::claude(None, &usage)
            ),
            Some(0.0031)
        );
    }
}
