use crate::pricing::{estimate_cost_and_cache_savings_usd, PriceContext};
use crate::harnesses::{default_home_for, open_sqlite_readonly_snapshot};
use crate::telemetry::MetricProvenance;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, Local, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    time::SystemTime,
};
use walkdir::WalkDir;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyProviderSlice {
    pub provider: String,
    pub output_tokens: u64,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub requests: usize,
    pub api_estimated_usd: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyModelSlice {
    pub model: String,
    pub requests: usize,
    pub output_tokens: u64,
    pub share_pct: f64,
    pub avg_tok_per_sec: Option<f64>,
    pub api_estimated_usd: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyHistoryPoint {
    pub date: String, // YYYY-MM-DD
    pub label: String,
    pub weekday: String,
    pub output_tokens: u64,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub requests: usize,
    pub unpriced_requests: usize,
    pub api_estimated_usd: f64,
    pub avg_tok_per_sec: Option<f64>,
    pub peak_tok_per_sec: Option<f64>,
    pub by_provider: Vec<DailyProviderSlice>,
    pub top_models: Vec<DailyModelSlice>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffortBreakdownRow {
    pub level: String, // ultra | max | xhigh | high | medium | low | unrecorded
    pub label: String,
    pub share_pct: f64,
    pub requests: usize,
    pub output_tokens: u64,
    pub avg_tok_per_sec: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelBreakdownRow {
    pub model: String,
    pub providers: Vec<String>,
    pub reference_price: Option<crate::reference_prices::ReferencePrice>,
    pub reference_requests: usize,
    pub unpriced_requests: usize,
    pub requests: usize,
    pub output_tokens: u64,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub avg_tok_per_sec: Option<f64>,
    pub api_estimated_usd: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentTreeItem {
    pub provider: String,
    pub session_id: String,
    pub parent_id: Option<String>,
    pub title: String,
    pub project_title: String,
    pub session_path: String,
    pub model: Option<String>,
    pub effort: String,
    pub is_subagent: bool,
    pub active: bool,
    pub perf_score: Option<u32>,
    pub live_tok_per_sec: Option<f64>,
    pub output_tokens: u64,
    pub input_tokens: u64,
    pub updated_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageHistoryReport {
    pub range_key: String,
    pub start_date: String,
    pub end_date: String,
    pub day_count: usize,
    pub provider_filter: String,
    pub total_output_tokens: u64,
    pub total_input_tokens: u64,
    pub total_cache_read_tokens: u64,
    pub total_cache_write_tokens: u64,
    pub total_requests: usize,
    pub active_days: usize,
    pub peak_input_day: Option<String>,
    pub avg_tok_per_sec: Option<f64>,
    pub peak_tok_per_sec: Option<f64>,
    pub speed_provenance: MetricProvenance,
    pub total_api_estimated_usd: f64,
    pub total_cache_saved_usd: f64,
    pub daily_avg_usd: f64,
    pub unpriced_requests: usize,
    pub output_delta_pct: Option<f64>,
    pub speed_delta_pct: Option<f64>,
    pub today_output_tokens: u64,
    pub today_input_tokens: u64,
    pub daily: Vec<DailyHistoryPoint>,
    pub efforts: Vec<EffortBreakdownRow>,
    pub models: Vec<ModelBreakdownRow>,
    pub agents: Vec<AgentTreeItem>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveTickPoint {
    pub timestamp_ms: i64,
    pub label: String,
    pub tok_per_sec: Option<f64>,
    pub generating_count: usize,
    pub tool_count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct RawEvent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    response_key: Option<String>,
    date: NaiveDate,
    timestamp_ms: i64,
    provider: String,
    session_id: String,
    parent_id: Option<String>,
    model: String,
    effort: String,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    api_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cache_saved_usd: Option<f64>,
    tok_per_sec: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    measured_duration_ms: Option<u64>,
}

pub fn infer_effort(model: &str, explicit_effort: Option<&str>, has_thinking: bool) -> String {
    if let Some(e) = explicit_effort {
        let low = e.trim().to_ascii_lowercase();
        if matches!(
            low.as_str(),
            "ultra" | "max" | "xhigh" | "high" | "medium" | "low"
        ) {
            return low;
        }
    }
    let m = model.to_ascii_lowercase();
    if m.contains("ultra") {
        "ultra".into()
    } else if m.contains("xhigh") || m.contains("extra-high") {
        "xhigh".into()
    } else if m.contains("-max") || m.contains("opus") {
        "max".into()
    } else if m.contains("high") || m.contains("reasoner") || m.contains("thinking") {
        "high".into()
    } else if m.contains("medium") || m.contains("sonnet") || m.contains("codex") {
        "medium".into()
    } else if m.contains("low") || m.contains("flash") || m.contains("mini") || m.contains("haiku")
    {
        "low".into()
    } else if has_thinking {
        "high".into()
    } else {
        "unrecorded".into()
    }
}

fn weekday_zh(d: NaiveDate) -> String {
    match d.weekday() {
        chrono::Weekday::Mon => "周一",
        chrono::Weekday::Tue => "周二",
        chrono::Weekday::Wed => "周三",
        chrono::Weekday::Thu => "周四",
        chrono::Weekday::Fri => "周五",
        chrono::Weekday::Sat => "周六",
        chrono::Weekday::Sun => "周日",
    }
    .to_string()
}

fn event_time(iso: &str) -> Option<(NaiveDate, i64)> {
    DateTime::parse_from_rfc3339(iso)
        .ok()
        .map(|dt| (dt.with_timezone(&Local).date_naive(), dt.timestamp_millis()))
}

fn date_from_epoch_ms_local(ms: i64) -> Option<NaiveDate> {
    if ms <= 0 {
        return None;
    }
    Utc.timestamp_millis_opt(ms)
        .single()
        .map(|dt| dt.with_timezone(&Local).date_naive())
}

fn collect_antigravity_events(path: &Path, out: &mut Vec<RawEvent>) -> bool {
    let Some(sid) = antigravity_session_id(path) else {
        return false;
    };
    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    let mut step_models = crate::antigravity_models::StepModels::default();
    for line in BufReader::new(file).lines() {
        let Ok(line) = line else { return false };
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if v.get("type").and_then(|s| s.as_str()) != Some("PLANNER_RESPONSE") {
            continue;
        }
        let Some((date, timestamp_ms)) = v
            .get("created_at")
            .and_then(|s| s.as_str())
            .and_then(event_time)
        else {
            continue;
        };
        let Some((total_in, out_tok, cache_r, cache_w)) = crate::harnesses::antigravity_usage(&v) else { continue };
        let model = step_models.name(path, &v).unwrap_or("antigravity").to_owned();
        let has_think = v
            .get("thinking")
            .and_then(|s| s.as_str())
            .map(|s| !s.is_empty())
            .unwrap_or(false);
        let effort = infer_effort(&model, None, has_think);
        let priced = estimate_cost_and_cache_savings_usd(&model, total_in, out_tok, cache_r, cache_w, PriceContext::at(Some(timestamp_ms)));
        let measured_duration_ms = step_models.duration_ms(path, &v);
        let tok_per_sec = measured_duration_ms.and_then(|ms| {
            (out_tok > 0 && ms > 0).then(|| ((out_tok as f64 * 1000.0 / ms as f64) * 10.0).round() / 10.0)
        });
        out.push(RawEvent {
            response_key: v["step_index"].as_u64().map(|n| format!("agy:{sid}:{n}")),
            date,
            timestamp_ms,
            provider: "antigravity".into(),
            session_id: sid.clone(),
            parent_id: None,
            model,
            effort,
            input_tokens: total_in,
            output_tokens: out_tok,
            cache_read_tokens: cache_r,
            cache_write_tokens: cache_w,
            api_usd: priced.map(|(c, _)| c),
            cache_saved_usd: priced.map(|(_, s)| s),
            tok_per_sec,
            measured_duration_ms,
        });
    }
    step_models.complete()
}

fn collect_dsh_events(path: &Path, out: &mut Vec<RawEvent>) -> bool {
    let Ok((detail,keys)) = crate::dsh_log::parse_with_keys(path) else { return false };
    for (call,(response_key, cache_saved_usd)) in detail.model_calls.into_iter().zip(keys) {
        let Some((date,timestamp_ms)) = event_time(&call.timestamp) else { continue };
        out.push(RawEvent {
            response_key, date, timestamp_ms, provider: "dsh".into(), session_id: detail.summary.session_id.clone(),
            parent_id: detail.summary.parent_id.clone(), model: call.model.unwrap_or_else(|| "dsh".into()), effort: "unrecorded".into(),
            input_tokens: call.input_tokens, output_tokens: call.output_tokens, cache_read_tokens: call.cache_read_tokens, cache_write_tokens: call.cache_write_tokens,
            api_usd: call.api_estimated_usd, cache_saved_usd, tok_per_sec: call.tok_per_sec, measured_duration_ms: call.duration_ms });
    }
    true
}

fn collect_opencode_events(db_path: &Path, out: &mut Vec<RawEvent>) -> bool {
    if !db_path.is_file() {
        return false;
    }
    let Ok(snap) = open_sqlite_readonly_snapshot(db_path) else {
        return false;
    };
    let mut parent_by_sid: HashMap<String, String> = HashMap::new();
    if let Ok(mut ps) = snap
        .conn
        .prepare("SELECT id, COALESCE(parent_id, '') FROM session WHERE parent_id IS NOT NULL AND parent_id != ''")
    {
        if let Ok(prows) = ps.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
            for (sid, pid) in prows.flatten() {
                if !pid.trim().is_empty() {
                    parent_by_sid.insert(sid, pid);
                }
            }
        }
    }
    let Ok(mut stmt) = snap
        .conn
        .prepare("SELECT session_id, time_created, data FROM message")
    else {
        return false;
    };
    let Ok(rows) = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
        ))
    }) else {
        return false;
    };
    for row in rows {
        let Ok((sid,created_ms,raw)) = row else { return false };
        let Ok(v) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if v.get("role").and_then(|s| s.as_str()) != Some("assistant") {
            continue;
        }
        let t_created = v
            .pointer("/time/created")
            .and_then(|n| n.as_i64())
            .unwrap_or(created_ms);
        let end_ms = v.pointer("/time/completed").and_then(Value::as_i64).unwrap_or(t_created);
        let Some(date) = date_from_epoch_ms_local(end_ms) else {
            continue;
        };
        let t_completed = v.pointer("/time/completed").and_then(|n| n.as_i64());
        let uncached_in = v
            .pointer("/tokens/input")
            .and_then(|n| n.as_u64())
            .unwrap_or(0);
        let out_tok = v
            .pointer("/tokens/output")
            .and_then(|n| n.as_u64())
            .unwrap_or(0);
        let cache_r = v
            .pointer("/tokens/cache/read")
            .and_then(|n| n.as_u64())
            .unwrap_or(0);
        let cache_w = v
            .pointer("/tokens/cache/write")
            .and_then(|n| n.as_u64())
            .unwrap_or(0);
        let reason_tok = v
            .pointer("/tokens/reasoning")
            .and_then(|n| n.as_u64())
            .unwrap_or(0);
        let total_in = uncached_in + cache_r + cache_w;
        let out_tok = out_tok + reason_tok;
        if total_in == 0 && out_tok == 0 { continue; }
        let model = v
            .get("modelID")
            .and_then(|s| s.as_str())
            .unwrap_or("opencode")
            .to_string();
        let rec_cost = v.get("cost").and_then(|n| n.as_f64()).filter(|c| *c > 0.0);
        let priced = estimate_cost_and_cache_savings_usd(&model, total_in, out_tok, cache_r, cache_w, PriceContext::at(Some(end_ms)).with_provider(v["providerID"].as_str()));
        let api_usd = rec_cost.or_else(|| priced.map(|(c, _)| c));
        let measured_duration_ms = t_completed.and_then(|e| {
            let dur = e.checked_sub(t_created)?;
            ((0..=900_000).contains(&dur) && out_tok > 0).then(|| dur.max(500) as u64)
        });
        let tps = measured_duration_ms.map(|dur| {
            ((out_tok as f64 / (dur as f64 / 1000.0)) * 10.0).round() / 10.0
        });
        let effort = infer_effort(&model, None, reason_tok > 0);
        let parent_id = parent_by_sid.get(&sid).cloned();
        out.push(RawEvent {
            response_key: None,
            date,
            timestamp_ms: end_ms,
            provider: "opencode".into(),
            session_id: sid,
            parent_id,
            model,
            effort,
            input_tokens: total_in,
            output_tokens: out_tok,
            cache_read_tokens: cache_r,
            cache_write_tokens: cache_w,
            api_usd,
            cache_saved_usd: priced.map(|(_, s)| s),
            tok_per_sec: tps,
            measured_duration_ms,
        });
    }
    true
}

fn collect_codex_events(p: &Path, out: &mut Vec<RawEvent>) -> bool {
    let Ok(file) = crate::codex_log::open(p) else { return false };
    let mut sid = p
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let mut parent_id: Option<String> = None;
    let mut model = "unknown".to_owned();
    let mut model_provider = None;
    let mut explicit_effort: Option<String> = None;
    let mut scope = crate::codex_log::RolloutScope::default();
    let mut codex_usage = crate::codex_log::Usage::default();
    let mut prev_ts_ms: Option<i64> = None;
    let mut streaming = false;

    let extract_fast_ts = |prefix: &str| -> Option<i64> {
        let marker = "\"timestamp\":\"";
        let start = prefix.find(marker)? + marker.len();
        let rest = &prefix[start..];
        let end = rest.find('"')?;
        DateTime::parse_from_rfc3339(&rest[..end])
            .ok()
            .map(|dt| dt.timestamp_millis())
    };

    let mut reader = BufReader::with_capacity(128 * 1024, file);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => return true,
            Err(_) => return false,
            Ok(_) => {}
        }
        // Fast path for compact rollout envelopes: track input/output timestamps without
        // JSON-parsing multi-megabyte tool results.
        let prefix_len = line.floor_char_boundary(line.len().min(280));
        let prefix = &line[..prefix_len];
        if let Some(end) = prefix.find("\"payload\":{") {
            if prefix[..end].ends_with("\"type\":\"response_item\",") {
                let tail = &prefix[end..];
                let is_input = tail.contains("_output\"")
                    || (tail.contains("\"type\":\"message\"")
                        && (tail.contains("\"role\":\"user\"")
                            || tail.contains("\"role\":\"developer\"")
                            || tail.contains("\"role\":\"system\"")));
                let is_output = tail.contains("\"type\":\"reasoning\"")
                    || tail.contains("_call\"")
                    || (tail.contains("\"type\":\"message\"")
                        && tail.contains("\"role\":\"assistant\""));
                if is_input && !streaming {
                    if let Some(ts) = extract_fast_ts(prefix) {
                        prev_ts_ms = Some(ts);
                    }
                } else if is_output {
                    streaming = true;
                }
                continue;
            }
        }
        if !line.contains("token_count")
            && !line.contains("token_usage_record")
            && !line.contains("turn_context")
            && !line.contains("session_meta")
            && !line.contains("task_started")
            && !line.contains("user_message")
            && !line.contains("task_complete")
            && !line.contains("turn_aborted")
            && !line.contains("\\u")
        {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let typ = v.get("type").and_then(|s| s.as_str()).unwrap_or("");
        let Some(pl) = v.get("payload") else { continue };
        let ts_str = v.get("timestamp").and_then(|s| s.as_str()).unwrap_or("");
        let ts_ms = DateTime::parse_from_rfc3339(ts_str)
            .ok()
            .map(|dt| dt.timestamp_millis());

        if !scope.accepts(&v, ts_ms) { continue; }
        if typ == "session_meta" {
            model_provider = pl["model_provider"].as_str().map(str::to_owned);
            if let Some(id) = pl.get("id").and_then(|s| s.as_str()) {
                sid = id.to_string();
            }
            if let Some(pid) = pl
                .pointer("/source/subagent/thread_spawn/parent_thread_id")
                .or_else(|| pl.get("parent_thread_id"))
                .or_else(|| pl.get("parent_id"))
                .and_then(|s| s.as_str())
                .filter(|s| !s.trim().is_empty())
            {
                parent_id = Some(pid.to_string());
            }
        } else if typ == "event_msg" && pl["type"] != "token_count" {
            match pl["type"].as_str().unwrap_or("") {
                "task_started" | "user_message" => {
                    if !streaming {
                        prev_ts_ms = ts_ms;
                    }
                }
                "task_complete" | "turn_aborted" => {
                    prev_ts_ms = None;
                    streaming = false;
                }
                _ => {}
            }
        } else if typ == "turn_context" {
            if let Some(m) = pl.get("model").and_then(|s| s.as_str()) {
                model = m.to_string();
            }
            if let Some(eff) = pl
                .get("effort")
                .or_else(|| pl.pointer("/reasoning/effort"))
                .or_else(|| pl.get("reasoning_effort"))
                .and_then(|s| s.as_str())
            {
                explicit_effort = Some(eff.to_string());
            }
            if prev_ts_ms.is_none() {
                prev_ts_ms = ts_ms;
            }
        } else if let Some(last_u) = codex_usage.event(&v, None) {
            let Some((date, timestamp_ms)) = event_time(ts_str) else {continue;};
            let in_tok = last_u
                .get("input_tokens")
                .and_then(|n| n.as_u64())
                .unwrap_or(0);
            let out_tok = last_u
                .get("output_tokens")
                .and_then(|n| n.as_u64())
                .unwrap_or(0);
            let cache_r = last_u
                .get("cached_input_tokens")
                .and_then(|n| n.as_u64())
                .unwrap_or(0);
            let cache_w = last_u["cache_write_input_tokens"].as_u64().unwrap_or(0);
            let reason_tok = last_u
                .get("reasoning_output_tokens")
                .and_then(|n| n.as_u64())
                .unwrap_or(0);
            let measured_duration_ms = match (prev_ts_ms, ts_ms) {
                (Some(a), Some(b)) if b >= a && b - a <= 900_000 && out_tok > 0 => {
                    Some((b - a).max(500) as u64)
                }
                _ => None,
            };
            let tps = measured_duration_ms
                .map(|ms| ((out_tok as f64 * 1000.0 / ms as f64) * 10.0).round() / 10.0);
            prev_ts_ms = ts_ms;
            streaming = false;
            let request_model = crate::codex_log::usage_model(pl).unwrap_or(&model);
            let effort = infer_effort(request_model, explicit_effort.as_deref(), reason_tok > 0);
            let priced = estimate_cost_and_cache_savings_usd(
                request_model, in_tok, out_tok, cache_r, cache_w,
                PriceContext::codex(ts_ms, model_provider.as_deref(), pl),
            );
            out.push(RawEvent {
                response_key: if typ == "token_usage_record" {
                    Some(pl["response_id"].as_str().map(str::to_owned).unwrap_or_else(||
                        format!("codex:{}:{timestamp_ms}", pl["thread_id"].as_str().unwrap_or(&sid))))
                } else {
                    pl.pointer("/info/total_token_usage/total_tokens").and_then(Value::as_u64)
                        .map(|n| format!("legacy:{sid}:{n}"))
                },
                date,
                timestamp_ms,
                provider: "codex".into(),
                session_id: sid.clone(),
                parent_id: parent_id.clone(),
                model: request_model.to_owned(),
                effort,
                input_tokens: in_tok,
                output_tokens: out_tok,
                cache_read_tokens: cache_r,
                cache_write_tokens: cache_w,
                api_usd: priced.map(|(c, _)| c),
                cache_saved_usd: priced.map(|(_, s)| s),
                tok_per_sec: tps,
                measured_duration_ms,
            });
        } else if typ == "event_msg" && streaming {
            // A mirrored token_count still ends the previous streaming interval.
            prev_ts_ms = ts_ms;
            streaming = false;
        }
    }
}

fn collect_claude_code_events(p: &Path, out: &mut Vec<RawEvent>) -> bool {
    let Ok(file) = fs::File::open(p) else { return false };
    let begin = out.len();
    let mut sidechain = false;
    let mut raw_id = String::new();
    let mut message_positions = HashMap::<String, usize>::new();
    let mut pending_start_ms: Option<i64> = None;
    let sid = p
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let mut parent_id: Option<String> = None;
    for line in BufReader::new(file).lines() {
        let Ok(line) = line else { return false };
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(id) = v["sessionId"].as_str().filter(|s| !s.is_empty() && *s != raw_id) {
            raw_id = id.to_owned();
        }
        sidechain |= v["isSidechain"].as_bool() == Some(true);
        if parent_id.is_none() && sidechain {
            if let Some(pid) = v
                .get("parentSessionId")
                .or_else(|| v.get("parentUuid"))
                .and_then(|s| s.as_str())
                .filter(|s| !s.trim().is_empty())
            {
                parent_id = Some(pid.to_string());
            }
        }
        let kind = v.get("type").and_then(|s| s.as_str()).unwrap_or("");
        if kind == "api-request" || kind == "user" {
            if let Some((_, ts)) = v.get("timestamp").and_then(|s| s.as_str()).and_then(event_time) {
                if kind == "api-request" || pending_start_ms.is_none() {
                    pending_start_ms = Some(ts);
                }
            }
            continue;
        }
        if kind != "assistant" {
            continue;
        }
        let Some(usage) = v.pointer("/message/usage") else {
            continue;
        };
        let Some((date, timestamp_ms)) = v
            .get("timestamp")
            .and_then(|s| s.as_str())
            .and_then(event_time)
        else {
            continue;
        };
        let uncached_in = usage
            .get("input_tokens")
            .and_then(|n| n.as_u64())
            .unwrap_or(0);
        let out_tok = usage
            .get("output_tokens")
            .and_then(|n| n.as_u64())
            .unwrap_or(0);
        let cache_r = usage
            .get("cache_read_input_tokens")
            .and_then(|n| n.as_u64())
            .unwrap_or(0);
        let cache_w = usage
            .get("cache_creation_input_tokens")
            .and_then(|n| n.as_u64())
            .unwrap_or(0);
        let total_in = uncached_in + cache_r + cache_w;
        let model = v
            .pointer("/message/model")
            .and_then(|s| s.as_str())
            .unwrap_or("claude-code")
            .to_string();
        let has_think = v
            .pointer("/message/content")
            .and_then(|c| c.as_array())
            .map(|arr| {
                arr.iter()
                    .any(|b| b.get("type").and_then(|s| s.as_str()) == Some("thinking"))
            })
            .unwrap_or(false);
        let effort = infer_effort(&model, None, has_think);
        let priced = estimate_cost_and_cache_savings_usd(&model, total_in, out_tok, cache_r, cache_w, PriceContext::claude(Some(timestamp_ms), usage));
        let stop_final = v.pointer("/message/stop_reason").is_some_and(|r| !r.is_null());
        let start_ms = if let Some(id) = v.pointer("/message/id").and_then(Value::as_str) {
            if let Some(&pos) = message_positions.get(id) {
                out[pos].measured_duration_ms.map(|d| out[pos].timestamp_ms - d as i64).or(pending_start_ms)
            } else {
                pending_start_ms.take()
            }
        } else {
            pending_start_ms.take()
        };
        let measured_duration_ms = if stop_final && out_tok > 0 {
            start_ms
                .and_then(|s| timestamp_ms.checked_sub(s))
                .filter(|d| (0..=900_000).contains(d))
                .map(|d| d.max(500) as u64)
        } else {
            None
        };
        let tok_per_sec = measured_duration_ms
            .map(|ms| ((out_tok as f64 * 1000.0 / ms as f64) * 10.0).round() / 10.0);
        let event = RawEvent {
            response_key: v.pointer("/message/id").and_then(Value::as_str).map(|id| format!("claude:{id}")),
            date,
            timestamp_ms,
            provider: "claude-code".into(),
            session_id: sid.clone(),
            parent_id: parent_id.clone(),
            model,
            effort,
            input_tokens: total_in,
            output_tokens: out_tok,
            cache_read_tokens: cache_r,
            cache_write_tokens: cache_w,
            api_usd: priced.map(|(c, _)| c),
            cache_saved_usd: priced.map(|(_, s)| s),
            tok_per_sec,
            measured_duration_ms,
        };
        if let Some(id) = v.pointer("/message/id").and_then(Value::as_str) {
            if let Some(&pos) = message_positions.get(id) {
                out[pos] = event;
                continue;
            }
            message_positions.insert(id.to_owned(), out.len());
        }
        out.push(event);
    }
    let (id, parent) = crate::harnesses::claude_identity(p, &raw_id, sidechain, parent_id);
    if id != sid || parent.is_some() {
        for event in &mut out[begin..] {
            event.session_id.clone_from(&id);
            event.parent_id.clone_from(&parent);
        }
    }
    true
}

fn collect_gemini_cli_events(p: &Path, out: &mut Vec<RawEvent>) -> bool {
    let Ok(val) = crate::telemetry::gemini_document(p) else { return false };
    let sid = val
        .get("sessionId")
        .and_then(|s| s.as_str())
        .map(String::from)
        .unwrap_or_else(|| {
            p.file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default()
        });
    let Some(msgs) = val.get("messages").and_then(|m| m.as_array()) else {
        return false;
    };
    let mut pending_start_ms: Option<i64> = None;
    for m in msgs {
        let mtype = m.get("type").and_then(|s| s.as_str()).unwrap_or("");
        if mtype == "user" {
            pending_start_ms = m.get("timestamp").and_then(|s| s.as_str()).and_then(event_time).map(|(_, ts)| ts);
            continue;
        }
        if mtype != "gemini" {
            continue;
        }
        let Some((date, timestamp_ms)) = m
            .get("timestamp")
            .and_then(|s| s.as_str())
            .and_then(event_time)
        else {
            continue;
        };
        let model = m
            .get("model")
            .and_then(|s| s.as_str())
            .unwrap_or("gemini-cli")
            .to_string();
        let Some(toks) = m.get("tokens").filter(|v| v.is_object()) else { continue };
        let toks = Some(toks);
        let in_tok = toks
            .and_then(|t| t.get("input"))
            .and_then(|n| n.as_u64())
            .unwrap_or(0);
        let out_tok = toks
            .and_then(|t| t.get("output"))
            .and_then(|n| n.as_u64())
            .unwrap_or(0);
        let cache_r = toks
            .and_then(|t| t.get("cached"))
            .and_then(|n| n.as_u64())
            .unwrap_or(0);
        let thoughts = toks
            .and_then(|t| t.get("thoughts"))
            .and_then(|n| n.as_u64())
            .unwrap_or(0);
        let in_tok = in_tok + toks.and_then(|t| t["tool"].as_u64()).unwrap_or(0);
        let out_tok = out_tok + thoughts;
        let measured_duration_ms = pending_start_ms
            .take()
            .and_then(|s| timestamp_ms.checked_sub(s))
            .filter(|d| (0..=900_000).contains(d) && out_tok > 0)
            .map(|d| d.max(500) as u64);
        let tok_per_sec = measured_duration_ms
            .map(|ms| ((out_tok as f64 * 1000.0 / ms as f64) * 10.0).round() / 10.0);
        pending_start_ms = Some(timestamp_ms);
        let effort = infer_effort(&model, None, thoughts > 0);
        let priced = estimate_cost_and_cache_savings_usd(&model, in_tok, out_tok, cache_r, 0, PriceContext::at(Some(timestamp_ms)));
        out.push(RawEvent {
            response_key: m["id"].as_str().map(|id| format!("gemini:{sid}:{id}")),
            date,
            timestamp_ms,
            provider: "gemini-cli".into(),
            session_id: sid.clone(),
            parent_id: None,
            model,
            effort,
            input_tokens: in_tok,
            output_tokens: out_tok,
            cache_read_tokens: cache_r,
            cache_write_tokens: 0,
            api_usd: priced.map(|(c, _)| c),
            cache_saved_usd: priced.map(|(_, s)| s),
            tok_per_sec,
            measured_duration_ms,
        });
    }
    true
}

pub(crate) fn antigravity_session_id(path: &Path) -> Option<String> {
    path.ancestors()
        .nth(3)?
        .file_name()
        .map(|id| id.to_string_lossy().into_owned())
}

pub(crate) fn history_paths(provider: &str, home: &Path) -> Vec<PathBuf> {
    if provider == "opencode" {
        let db = home.join("opencode.db");
        return db.is_file().then_some(db).into_iter().collect();
    }
    if provider == "antigravity" {
        return fs::read_dir(home.join("brain"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|dir| crate::harnesses::antigravity_transcript(&dir.path()))
            .filter(|path| path.is_file())
            .collect();
    }
    let (roots, depth, extension) = match provider {
        "codex" => (
            vec![home.join("sessions"), home.join("archived_sessions")],
            6,
            "jsonl",
        ),
        "dsh" => (vec![home.join("sessions")], 4, "jsonl"),
        "claude-code" => (vec![home.join("projects")], 4, "jsonl"),
        "gemini-cli" => (vec![home.to_owned()], 3, "json"),
        _ => return Vec::new(),
    };
    roots
        .into_iter()
        .flat_map(|dir| WalkDir::new(dir).max_depth(depth).into_iter().flatten())
        .filter(|entry| {
            entry.file_type().is_file()
                && (entry.path().extension().and_then(|e| e.to_str()) == Some(extension) || provider == "gemini-cli" && entry.path().extension().is_some_and(|e| e=="jsonl") || provider == "dsh" || provider=="codex" && crate::codex_log::accepts(entry.path()))
                && (provider != "dsh" || matches!(entry.file_name().to_str(), Some("session.v4.jsonl" | "session.v4.jsonl.zstd")))
                && (provider != "gemini-cli"
                    || entry
                        .path()
                        .parent()
                        .and_then(Path::file_name)
                        .is_some_and(|name| name == "chats"))
        })
        .map(|entry| entry.into_path())
        .collect()
}

type FileStamp = (u64, SystemTime);

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

struct CachedHistoryFile {
    stamp: SourceStamp,
    events: Arc<Vec<RawEvent>>,
}

// Cache usage metadata only. A changed log is reparsed and replaces its previous contribution.
#[derive(Default)]
pub struct HistoryFileCache {
    pub reference_prices: crate::reference_prices::Prices,
    providers: HashMap<&'static str, HashMap<PathBuf, CachedHistoryFile>>,
    calendar: HistoryCalendar,
    disk_synced: HashSet<&'static str>,
    disk_path: Option<PathBuf>,
}
impl HistoryFileCache {
    pub fn with_disk(path: PathBuf) -> Self {
        Self { disk_path: Some(path), ..Self::default() }
    }
}

// Open lazily so a disabled monitor never creates the database.
fn open_usage_cache(path: &Path) -> Option<rusqlite::Connection> {
    fs::create_dir_all(path.parent()?).ok()?;
    let db = rusqlite::Connection::open(path).ok()?;
    db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS history_v1 (
        provider TEXT NOT NULL, path TEXT NOT NULL, stamp TEXT NOT NULL, events BLOB NOT NULL,
        PRIMARY KEY(provider,path)
    )").ok()?;
    Some(db)
}

pub(crate) type SourceStamp = (FileStamp, Option<FileStamp>, Option<FileStamp>);

fn stamp_key(provider: &str, stamp: SourceStamp) -> Option<String> {
    fn key((size, modified): FileStamp) -> Option<String> {
        let nanos = modified.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_nanos();
        Some(format!("{size}:{nanos}"))
    }
    let revision = if provider == "claude-code" { 6 } else { 5 };
    Some(format!("price-{}-{revision}:{}:{}:{}", crate::pricing::catalog_version(), key(stamp.0)?, stamp.1.and_then(key).unwrap_or_default(), stamp.2.and_then(key).unwrap_or_default()))
}

fn read_cached(db: &rusqlite::Connection, provider: &str, path: &Path, stamp: SourceStamp) -> Option<Vec<RawEvent>> {
    let mut lookup = db.prepare_cached(
        "SELECT events FROM history_v1 WHERE provider=?1 AND path=?2 AND stamp=?3",
    ).ok()?;
    // Decode the borrowed SQLite blob before releasing the row. Large rollouts
    // otherwise need a second full-size buffer just to populate the memory cache.
    let mut events: Vec<RawEvent> = lookup.query_row(
        rusqlite::params![provider, path.to_str()?, stamp_key(provider, stamp)?],
        |row| Ok(serde_json::from_slice(row.get_ref(0)?.as_blob()?))
    ).ok()?.ok()?;
    for event in &mut events {
        event.date = date_from_epoch_ms_local(event.timestamp_ms)?;
    }
    Some(events)
}

pub(crate) fn source_stamp(provider: &str, path: &Path) -> Option<SourceStamp> {
    let database = (provider == "antigravity").then(|| crate::antigravity_models::database_for(path)).flatten();
    let wal = if provider == "opencode" { Some(path.with_extension("db-wal")) }
              else { database.as_ref().map(|p| p.with_extension("db-wal")) };
    Some((file_stamp(path)?, database.as_deref().and_then(file_stamp), wal.as_deref().and_then(file_stamp)))
}

fn parse_history_file(provider: &str, path: &Path) -> (bool, Vec<RawEvent>) {
    let mut events = Vec::new();
    let complete = match provider {
        "antigravity" => collect_antigravity_events(path, &mut events),
        "opencode" => collect_opencode_events(path, &mut events),
        "dsh" => collect_dsh_events(path, &mut events),
        "codex" => collect_codex_events(path, &mut events),
        "claude-code" => collect_claude_code_events(path, &mut events),
        "gemini-cli" => collect_gemini_cli_events(path, &mut events),
        _ => unreachable!(),
    };
    (complete,events)
}

type HistorySources = Vec<(PathBuf, Arc<Vec<RawEvent>>)>;

// Store contiguous runs, not copies of events or strings. Runs preserve file order,
// including out-of-order dates and gaps left by duplicate responses.
struct DayRun {
    date: NaiveDate,
    source: usize,
    rows: std::ops::Range<usize>,
}

#[derive(Default)]
struct HistoryCalendar {
    sources: Vec<Weak<Vec<RawEvent>>>,
    first_date: Option<NaiveDate>,
    runs: Vec<DayRun>,
}

impl HistoryCalendar {
    fn refresh(&mut self, sources: &HistorySources) {
        // Immutable Arcs change on edits, removals or transient reads. Weak handles
        // prevent address reuse without keeping old event buffers alive.
        if self.sources.len() == sources.len()
            && self.sources.iter().zip(sources).all(|(old, (_, current))| {
                std::ptr::eq(old.as_ptr(), Arc::as_ptr(current))
            })
        {
            return;
        }
        // First occurrence wins across files and dates, before range filtering.
        // Most logs have a key for every event. Avoid repeated rehashing when a
        // source changes, while reserving nothing for sources without keys.
        let keyed = sources.iter()
            .filter(|(_, rows)| rows.first().is_some_and(|e| e.response_key.is_some()))
            .map(|(_, rows)| rows.len())
            .sum();
        let mut claimed = HashSet::with_capacity(keyed);
        let mut runs: Vec<DayRun> = Vec::with_capacity(sources.len());
        let mut first_date = None;
        for (source, (_, records)) in sources.iter().enumerate() {
            for (row, event) in records.iter().enumerate() {
                let date = event.date;
                first_date = Some(date.min(first_date.unwrap_or(date)));
                if event.response_key.as_deref().is_some_and(|key| !claimed.insert(key)) {
                    continue;
                }
                if let Some(last) = runs.last_mut() {
                    if last.source == source && last.rows.end == row && last.date == date {
                        last.rows.end += 1;
                        continue;
                    }
                }
                runs.push(DayRun { date, source, rows: row..row + 1 });
            }
        }
        self.sources = sources.iter().map(|(_, events)| Arc::downgrade(events)).collect();
        self.first_date = first_date;
        self.runs = runs;
    }
}

fn prune_stale_paths(
    db: &mut rusqlite::Connection,
    provider: &str,
    paths: &[PathBuf],
) -> rusqlite::Result<()> {
    let live: HashSet<&str> = paths.iter().filter_map(|p| p.to_str()).collect();
    let mut stale = Vec::new();
    {
        let mut stmt = db.prepare_cached("SELECT path FROM history_v1 WHERE provider = ?1")?;
        let mut rows = stmt.query([provider])?;
        while let Some(row) = rows.next()? {
            let path = row.get_ref(0)?.as_str()?;
            if !live.contains(path) {
                stale.push(path.to_owned());
            }
        }
    }
    if !stale.is_empty() {
        let tx = db.transaction()?;
        for path in stale {
            tx.execute(
                "DELETE FROM history_v1 WHERE provider = ?1 AND path = ?2",
                rusqlite::params![provider, path],
            )?;
        }
        tx.commit()?;
    }
    Ok(())
}

fn historical_sources(
    home_for: &impl Fn(&str) -> PathBuf,
    filter: &str,
    cache: &mut HistoryFileCache,
) -> HistorySources {
    let mut sources = Vec::new();
    let mut ag_ids = HashSet::new();
    // Share one connection across the selected providers, including its prepared
    // statements. Keep write transactions short and outside the log scan.
    let mut disk = std::cell::OnceCell::new();
    let open_disk = || cache.disk_path.as_deref().and_then(open_usage_cache);
    for provider in [
        "antigravity",
        "dsh",
        "opencode",
        "codex",
        "claude-code",
        "gemini-cli",
    ] {
        if filter != "all"
            && filter != provider
            && !(provider == "antigravity" && filter == "gemini-cli")
        {
            continue;
        }
        let mut paths = history_paths(provider, &home_for(provider));
        if provider == "codex" { paths.sort_unstable(); }
        if provider == "antigravity" {
            ag_ids.extend(paths.iter().filter_map(|p| antigravity_session_id(p)));
            if filter == "gemini-cli" {
                continue;
            }
        }
        let files = cache.providers.entry(provider).or_default();
        let mut previous = std::mem::take(files);
        let mut missing = Vec::new();
        let mut transient = HashMap::new();
        for path in &paths {
            let Some(stamp) = source_stamp(provider, path) else { continue };
            if let Some((key, entry)) = previous.remove_entry(path).filter(|(_, entry)| entry.stamp == stamp) {
                files.insert(key, entry);
            } else if let Some(events) = disk.get_or_init(open_disk).as_ref()
                .and_then(|db| read_cached(db, provider, path, stamp))
            {
                files.insert(path.clone(), CachedHistoryFile { stamp, events: Arc::new(events) });
            } else {
                missing.push((path, stamp));
            }
        }
        // Decode independent files concurrently on cold starts. Publish in traversal order
        // below, so the owner of a duplicate response does not depend on thread timing.
        let workers = if missing.is_empty() {
            0
        } else {
            std::thread::available_parallelism().map_or(1, usize::from).min(4)
        };
        let cursor = std::sync::atomic::AtomicUsize::new(0);
        let parsed = std::thread::scope(|scope| {
            let mut workers_out = Vec::new();
            for _ in 0..workers.min(missing.len()) {
                workers_out.push(scope.spawn(|| {
                    let mut batch = Vec::new();
                    while let Some(&(path, stamp)) = missing.get(cursor.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                        let (complete, events) = parse_history_file(provider, path);
                        batch.push((path, stamp, complete && source_stamp(provider,path) == Some(stamp), events));
                    }
                    batch
                }));
            }
            workers_out.into_iter().flat_map(|w| w.join().expect("history reader failed")).collect::<Vec<_>>()
        });
        if !parsed.is_empty() {
            let tx = disk.get_mut().and_then(Option::as_mut).and_then(|db| db.transaction().ok());
            let mut insert = tx.as_ref().and_then(|tx| {
                tx.prepare_cached("INSERT OR REPLACE INTO history_v1 VALUES(?1,?2,?3,?4)").ok()
            });
            for (path,stamp,stable,events) in parsed {
                if !stable {
                    transient.insert(path, Arc::new(events));
                    continue;
                }
                if let (Some(stmt), Some(name)) = (insert.as_mut(), path.to_str()) {
                    if let (Some(key), Ok(blob)) = (stamp_key(provider, stamp), serde_json::to_vec(&events)) {
                        let _ = stmt.execute(rusqlite::params![provider, name, key, blob]);
                    }
                }
                files.insert(path.clone(), CachedHistoryFile {stamp,events:Arc::new(events)});
            }
            drop(insert);
            if let Some(tx) = tx { let _ = tx.commit(); }
        }
        // Reconcile disk paths on first use and removals. Retry failed scans and
        // transient reads; switching periods over the same files needs no SQLite.
        if !previous.is_empty() || files.len() != paths.len() {
            cache.disk_synced.remove(provider);
        }
        if cache.disk_path.is_some() && !cache.disk_synced.contains(provider) {
            disk.get_or_init(open_disk);
            if let Some(db) = disk.get_mut().and_then(Option::as_mut) {
                if prune_stale_paths(db, provider, &paths).is_ok() && paths.len() == files.len() {
                    cache.disk_synced.insert(provider);
                }
            }
        }
        for path in &paths {
            let Some(events) = files.get(path).map(|c| &c.events).or_else(|| transient.get(path)) else { continue };
            if provider != "gemini-cli" || !events.first().is_some_and(|e| ag_ids.contains(&e.session_id)) {
                sources.push((path.clone(),Arc::clone(events)));
            }
        }
    }
    sources
}

pub fn build_usage_history(
    custom_homes: &HashMap<String, String>,
    range_key: &str,
    provider_filter: &str,
    sessions: &[crate::telemetry::SessionTelemetrySummary],
    cache: &mut HistoryFileCache,
) -> UsageHistoryReport {
    let home_for = |id: &str| {
        custom_homes
            .get(id)
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| default_home_for(id))
    };

    let sources = historical_sources(&home_for, provider_filter, cache);
    cache.calendar.refresh(&sources);
    let today = Local::now().date_naive();
    let (start_date, end_date) = match range_key {
        "today" => (today, today),
        "yesterday" => (
            today - ChronoDuration::days(1),
            today - ChronoDuration::days(1),
        ),
        "7d" => (today - ChronoDuration::days(6), today),
        "90d" => (today - ChronoDuration::days(89), today),
        "year" => (
            NaiveDate::from_ymd_opt(today.year(), 1, 1).unwrap_or(today),
            today,
        ),
        "all" => {
            let min_d = cache.calendar.first_date
                .unwrap_or(today - ChronoDuration::days(29));
            (min_d, today)
        }
        _ => (today - ChronoDuration::days(29), today), // default 30d
    };
    let day_count = ((end_date - start_date).num_days().max(0) + 1) as usize;
    let prev_end = start_date - ChronoDuration::days(1);
    let prev_start = prev_end - ChronoDuration::days((day_count as i64 - 1).max(0));

    let mut today_out = 0u64;
    let mut today_in = 0u64;
    let mut prev_out = 0u64;
    let mut prev_measured_out = 0u128;
    let mut prev_measured_ms = 0u128;

    fn weighted_speed(measured_out: u128, measured_ms: u128) -> Option<f64> {
        (measured_out > 0 && measured_ms > 0)
            .then(|| ((measured_out as f64 * 1000.0 / measured_ms as f64) * 10.0).round() / 10.0)
    }

    #[derive(Default)]
    struct DayAcc<'a> {
        out: u64,
        inp: u64,
        cache: u64,
        writes: u64,
        reqs: usize,
        unpriced: usize,
        usd: f64,
        cache_saved_usd: f64,
        measured_out: u128,
        measured_ms: u128,
        speed_peak: f64,
        by_prov: BTreeMap<&'a str, (u64, u64, u64, usize, f64, u64)>,
        by_model: BTreeMap<&'a str, (usize, u64, u128, u128, f64, bool)>,
    }

    let mut days_map: BTreeMap<NaiveDate, DayAcc> = BTreeMap::new();
    // Pre-populate continuous calendar range (up to 120 buckets for readability)
    if day_count <= 120 {
        for offset in 0..day_count {
            let d = start_date + ChronoDuration::days(offset as i64);
            days_map.insert(d, DayAcc::default());
        }
    }

    let mut effort_map: HashMap<&str, (usize, u64, u128, u128)> = HashMap::new();
    let mut model_map: BTreeMap<
        &str,
        (HashSet<&str>, usize, u64, u64, u64, u128, u128, f64, bool, u64),
    > = BTreeMap::new();

    let references = &cache.reference_prices;
    let mut coverage: HashMap<&str, (usize, usize)> = HashMap::new();
    let mut agent_totals: HashMap<(&str, &str), AgentTreeItem> = HashMap::new();
    for (path, ev) in cache.calendar.runs
        .iter()
        .filter(|run| run.date == today || (prev_start..=end_date).contains(&run.date))
        .flat_map(|run| {
            let (path, records) = &sources[run.source];
            records[run.rows.clone()].iter().map(move |ev| (path, ev))
        })
    {
        let timed_pair = ev
            .measured_duration_ms
            .filter(|&ms| ms > 0 && ev.output_tokens > 0)
            .map(|ms| (u128::from(ev.output_tokens), u128::from(ms)))
            .or_else(|| {
                ev.tok_per_sec
                    .filter(|&s| s > 0.0 && ev.output_tokens > 0)
                    .map(|s| {
                        let ms = ((ev.output_tokens as f64 * 1000.0 / s).round() as u128).max(500);
                        (u128::from(ev.output_tokens), ms)
                    })
            });
        if ev.date == today {
            today_out += ev.output_tokens;
            today_in += ev.input_tokens;
        }
        if ev.date >= prev_start && ev.date <= prev_end {
            prev_out += ev.output_tokens;
            if let Some((mo, mm)) = timed_pair {
                prev_measured_out += mo;
                prev_measured_ms += mm;
            }
        }
        if ev.date < start_date || ev.date > end_date {
            continue;
        }
        let agent = agent_totals
            .entry((&ev.provider, &ev.session_id))
            .or_insert_with(|| AgentTreeItem {
                provider: ev.provider.clone(),
                session_id: ev.session_id.clone(),
                parent_id: ev.parent_id.clone(),
                title: ev.session_id.clone(),
                project_title: String::new(),
                session_path: path.to_string_lossy().into_owned(),
                model: None,
                effort: String::new(),
                is_subagent: ev.parent_id.is_some(),
                active: false,
                perf_score: None,
                live_tok_per_sec: None,
                output_tokens: 0,
                input_tokens: 0,
                updated_ms: i64::MIN,
            });
        if agent.parent_id.is_none() && ev.parent_id.is_some() {
            agent.parent_id = ev.parent_id.clone();
            agent.is_subagent = true;
        }
        agent.output_tokens += ev.output_tokens;
        agent.input_tokens += ev.input_tokens;
        if ev.timestamp_ms >= agent.updated_ms {
            agent.updated_ms = ev.timestamp_ms;
            if agent.model.as_deref() != Some(ev.model.as_str()) {
                agent.model = Some(ev.model.clone());
            }
            agent.effort.clone_from(&ev.effort);
        }
        let custom_ref = if ev.api_usd.is_none() && !references.is_empty() {
            references.get(&ev.model.to_ascii_lowercase())
        } else {
            None
        };
        let api_usd = ev.api_usd.or_else(|| {
            custom_ref.map(|p| {
                p.cost(
                    ev.input_tokens,
                    ev.output_tokens,
                    ev.cache_read_tokens,
                    ev.cache_write_tokens,
                )
            })
        });
        let cache_saved = ev.cache_saved_usd.or_else(|| {
            if ev.api_usd.is_none() {
                custom_ref.map(|p| {
                    if p.input > p.cache_read && ev.cache_read_tokens > 0 {
                        ev.cache_read_tokens as f64 * (p.input - p.cache_read) / 1_000_000.0
                    } else {
                        0.0
                    }
                })
            } else {
                None
            }
        });
        if ev.api_usd.is_none() {
            let (custom, missing) = coverage.entry(&ev.model).or_default();
            if api_usd.is_some() { *custom += 1; } else { *missing += 1; }
        }
        let d_acc = days_map.entry(ev.date).or_default();
        d_acc.out += ev.output_tokens;
        d_acc.inp += ev.input_tokens;
        d_acc.writes += ev.cache_write_tokens;
        d_acc.cache += ev.cache_read_tokens;
        d_acc.reqs += 1;
        if let Some(c) = api_usd {
            d_acc.usd += c;
        } else {
            d_acc.unpriced += 1;
        }
        if let Some(saved) = cache_saved {
            d_acc.cache_saved_usd += saved;
        }
        if let Some((mo, mm)) = timed_pair {
            d_acc.measured_out += mo;
            d_acc.measured_ms += mm;
            let rate = mo as f64 * 1000.0 / mm as f64;
            if rate > d_acc.speed_peak {
                d_acc.speed_peak = rate;
            }
        }
        let p_slot = d_acc.by_prov.entry(&ev.provider).or_default();
        p_slot.0 += ev.output_tokens;
        p_slot.1 += ev.input_tokens;
        p_slot.2 += ev.cache_read_tokens;
        p_slot.5 += ev.cache_write_tokens;
        p_slot.3 += 1;
        p_slot.4 += api_usd.unwrap_or(0.0);

        let m_slot = d_acc.by_model.entry(&ev.model).or_default();
        m_slot.0 += 1;
        m_slot.1 += ev.output_tokens;
        if let Some((mo, mm)) = timed_pair {
            m_slot.2 += mo;
            m_slot.3 += mm;
        }
        if let Some(c) = api_usd {
            m_slot.4 += c;
            m_slot.5 = true;
        }

        let eff = effort_map.entry(&ev.effort).or_default();
        eff.0 += 1;
        eff.1 += ev.output_tokens;
        if let Some((mo, mm)) = timed_pair {
            eff.2 += mo;
            eff.3 += mm;
        }

        let gm = model_map.entry(&ev.model).or_default();
        gm.0.insert(&ev.provider);
        gm.1 += 1;
        gm.2 += ev.output_tokens;
        gm.3 += ev.input_tokens;
        gm.9 += ev.cache_write_tokens;
        gm.4 += ev.cache_read_tokens;
        if let Some((mo, mm)) = timed_pair {
            gm.5 += mo;
            gm.6 += mm;
        }
        if let Some(c) = api_usd {
            gm.7 += c;
            gm.8 = true;
        }
    }

    let mut total_out = 0u64;
    let mut total_in = 0u64;
    let mut total_cache = 0u64;
    let mut total_reqs = 0usize;
    let mut unpriced_reqs = 0usize;
    let mut total_usd = 0.0f64;
    let mut total_cache_saved_usd = 0.0f64;
    let mut active_days = 0usize;
    let mut peak_in = 0u64;
    let mut peak_day: Option<String> = None;
    let mut total_measured_out = 0u128;
    let mut total_measured_ms = 0u128;
    let mut period_peak_speed = 0.0f64;

    let mut daily = Vec::with_capacity(days_map.len());
    for (date, acc) in days_map {
        total_out += acc.out;
        total_in += acc.inp;
        total_cache += acc.cache;
        total_reqs += acc.reqs;
        unpriced_reqs += acc.unpriced;
        total_usd += acc.usd;
        total_cache_saved_usd += acc.cache_saved_usd;
        if acc.reqs > 0 {
            active_days += 1;
        }
        if acc.inp > peak_in {
            peak_in = acc.inp;
            peak_day = Some(format!("{}/{}", date.month(), date.day()));
        }
        total_measured_out += acc.measured_out;
        total_measured_ms += acc.measured_ms;
        if acc.speed_peak > period_peak_speed {
            period_peak_speed = acc.speed_peak;
        }

        let by_provider: Vec<DailyProviderSlice> = acc
            .by_prov
            .into_iter()
            .map(|(provider, (o, i, c, r, u, w))| DailyProviderSlice {
                provider: provider.to_owned(),
                output_tokens: o,
                input_tokens: i,
                cache_read_tokens: c,
                cache_write_tokens: w,
                requests: r,
                api_estimated_usd: (u * 100.0).round() / 100.0,
            })
            .collect();

        let mut top_models: Vec<DailyModelSlice> = acc
            .by_model
            .into_iter()
            .map(
                |(model, (reqs, out_t, mo, mm, usd, has_price))| DailyModelSlice {
                    model: model.to_owned(),
                    requests: reqs,
                    output_tokens: out_t,
                    share_pct: if acc.out > 0 {
                        ((out_t as f64 / acc.out as f64) * 1000.0).round() / 10.0
                    } else {
                        0.0
                    },
                    avg_tok_per_sec: weighted_speed(mo, mm),
                    api_estimated_usd: if has_price {
                        Some((usd * 100.0).round() / 100.0)
                    } else {
                        None
                    },
                },
            )
            .collect();
        top_models.sort_by(|a, b| b.output_tokens.cmp(&a.output_tokens));
        top_models.truncate(4);

        daily.push(DailyHistoryPoint {
            date: date.format("%Y-%m-%d").to_string(),
            label: format!("{}/{}", date.month(), date.day()),
            weekday: weekday_zh(date),
            output_tokens: acc.out,
            input_tokens: acc.inp,
            cache_read_tokens: acc.cache,
            cache_write_tokens: acc.writes,
            requests: acc.reqs,
            unpriced_requests: acc.unpriced,
            api_estimated_usd: (acc.usd * 100.0).round() / 100.0,
            avg_tok_per_sec: weighted_speed(acc.measured_out, acc.measured_ms),
            peak_tok_per_sec: if acc.speed_peak > 0.0 {
                Some((acc.speed_peak * 10.0).round() / 10.0)
            } else {
                None
            },
            by_provider,
            top_models,
        });
    }

    let effort_order = [
        ("ultra", "ultra"),
        ("max", "max"),
        ("xhigh", "xhigh"),
        ("high", "high"),
        ("medium", "medium"),
        ("low", "low"),
        ("unrecorded", "未记录"),
    ];
    let efforts: Vec<EffortBreakdownRow> = effort_order
        .into_iter()
        .map(|(level, label)| {
            let (reqs, out_t, mo, mm) = effort_map.get(level).copied().unwrap_or_default();
            EffortBreakdownRow {
                level: level.into(),
                label: label.into(),
                share_pct: if total_reqs > 0 {
                    ((reqs as f64 / total_reqs as f64) * 1000.0).round() / 10.0
                } else {
                    0.0
                },
                requests: reqs,
                output_tokens: out_t,
                avg_tok_per_sec: weighted_speed(mo, mm),
            }
        })
        .collect();

    let mut models: Vec<ModelBreakdownRow> = model_map
        .into_iter()
        .map(
            |(model, (provs, reqs, out_t, in_t, cache_t, mo, mm, usd, priced, writes))| {
                let mut providers: Vec<String> = provs.into_iter().map(str::to_owned).collect();
                providers.sort();
                let (reference_requests, unpriced_requests) = coverage.get(model).copied().unwrap_or_default();
                ModelBreakdownRow {
                    reference_requests, unpriced_requests,
                    reference_price: references.get(&model.to_ascii_lowercase()).copied(),
                    model: model.to_owned(),
                    providers,
                    requests: reqs,
                    output_tokens: out_t,
                    input_tokens: in_t,
                    cache_read_tokens: cache_t,
                    cache_write_tokens: writes,
                    avg_tok_per_sec: weighted_speed(mo, mm),
                    api_estimated_usd: if priced {
                        Some((usd * 100.0).round() / 100.0)
                    } else {
                        None
                    },
                }
            },
        )
        .collect();
    models.sort_by(|a, b| b.output_tokens.cmp(&a.output_tokens));

    let avg_speed = weighted_speed(total_measured_out, total_measured_ms);
    let peak_speed = (period_peak_speed > 0.0).then(|| (period_peak_speed * 10.0).round() / 10.0);
    let output_delta = if prev_out > 0 {
        Some((((total_out as f64 - prev_out as f64) / prev_out as f64) * 1000.0).round() / 10.0)
    } else {
        None
    };
    let speed_delta = match (avg_speed, weighted_speed(prev_measured_out, prev_measured_ms)) {
        (Some(cur), Some(prev)) if prev > 0.0 => {
            Some((((cur - prev) / prev) * 1000.0).round() / 10.0)
        }
        _ => None,
    };

    // Logs supply the rows even before the first dashboard snapshot has completed.
    let mut agents: Vec<_> = agent_totals.into_values().collect();
    agents.sort_unstable_by(|a, b| {
        b.updated_ms
            .cmp(&a.updated_ms)
            .then_with(|| a.provider.cmp(&b.provider))
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    agents.truncate(20);
    for agent in &mut agents {
        if let Some(s) = sessions
            .iter()
            .find(|s| s.provider == agent.provider && s.session_id == agent.session_id)
        {
            agent.title.clone_from(&s.title);
            agent.project_title.clone_from(&s.project_title);
            agent.active = s.active_recently;
            if agent.parent_id.is_none() && s.parent_id.is_some() {
                agent.parent_id.clone_from(&s.parent_id);
                agent.is_subagent = true;
            }
            if let Some(speed) = s.avg_tok_per_sec.filter(|_| s.model_calls > 0) {
                let cache_ratio = if s.input_tokens == 0 {
                    0.0
                } else {
                    s.cache_read_tokens as f64 / s.input_tokens as f64
                };
                let tool_ok = if s.tool_call_count == 0 {
                    1.0
                } else {
                    1.0 - s.tool_error_count as f64 / s.tool_call_count as f64
                };
                agent.perf_score = Some(
                    ((speed.min(120.0) / 120.0 * 350.0 + cache_ratio * 350.0 + tool_ok * 300.0)
                        .round() as u32)
                        .clamp(100, 999),
                );
            }
        }
    }

    UsageHistoryReport {
        range_key: range_key.to_string(),
        start_date: start_date.format("%Y-%m-%d").to_string(),
        end_date: end_date.format("%Y-%m-%d").to_string(),
        day_count,
        provider_filter: provider_filter.to_string(),
        total_output_tokens: total_out,
        total_input_tokens: total_in,
        total_cache_read_tokens: total_cache,
        total_cache_write_tokens: daily.iter().map(|d| d.cache_write_tokens).sum(),
        total_requests: total_reqs,
        active_days,
        peak_input_day: peak_day,
        avg_tok_per_sec: avg_speed,
        peak_tok_per_sec: peak_speed,
        speed_provenance: if avg_speed.is_some() {
            MetricProvenance::Measured
        } else {
            MetricProvenance::Unavailable
        },
        total_api_estimated_usd: (total_usd * 100.0).round() / 100.0,
        total_cache_saved_usd: (total_cache_saved_usd * 100.0).round() / 100.0,
        daily_avg_usd: if active_days > 0 {
            ((total_usd / active_days as f64) * 100.0).round() / 100.0
        } else {
            0.0
        },
        unpriced_requests: unpriced_reqs,
        output_delta_pct: output_delta,
        speed_delta_pct: speed_delta,
        today_output_tokens: today_out,
        today_input_tokens: today_in,
        daily,
        efforts,
        models,
        agents,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_agent_ids_agree_across_catalog_history_and_cockpit() {
        let home = std::env::temp_dir().join(format!("prism-claude-identity-{}", std::process::id()));
        let base = home.join("projects/p/main/subagents");
        fs::create_dir_all(&base).unwrap();
        let path = base.join("agent-123.jsonl");
        fs::write(&path, r#"{"type":"assistant","sessionId":"main","timestamp":"2026-12-10T08:00:00Z","message":{"id":"answer","usage":{"input_tokens":10,"output_tokens":7}}}"#).unwrap();
        let cat = crate::harnesses::read_native_catalog("claude-code", home.to_str(), "zh").unwrap();
        let row = &cat.projects[0].sessions[0];
        let detail = crate::telemetry::parse_claude_code_session_detail(&path).unwrap();
        let mut events = Vec::new();
        assert!(collect_claude_code_events(&path, &mut events));
        assert_eq!(row.id, "main::subagent::agent-123");
        assert_eq!(row.id, detail.summary.session_id);
        assert_eq!(row.id, events[0].session_id);
        assert_eq!(events[0].parent_id.as_deref(), Some("main"));
        assert_eq!(detail.summary.parent_id, events[0].parent_id);
        assert_eq!(events[0].output_tokens, 7);
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    #[ignore = "synthetic usage history benchmark"]
    fn benchmark_period_changes() {
        use std::fmt::Write;
        let dir = std::env::temp_dir().join(format!(
            "prism-history-bench-{}-{}", std::process::id(), crate::telemetry::now_ms()
        ));
        let logs = dir.join("sessions");
        fs::create_dir_all(&logs).unwrap();
        let homes = HashMap::from([("codex".into(), dir.to_string_lossy().into_owned())]);
        let mut cache = HistoryFileCache::with_disk(dir.join("usage.sqlite"));
        let today = Local::now().date_naive();
        for n in 0..120 {
            let time = (today - ChronoDuration::days(n % 60))
                .and_hms_opt(12, 0, 0).unwrap().and_local_timezone(Local).unwrap().to_rfc3339();
            let mut buf = String::new();
            writeln!(buf, r#"{{"timestamp":"{time}","type":"session_meta","payload":{{"id":"s-{n}"}}}}"#).unwrap();
            for i in 0..1000 {
                writeln!(buf, r#"{{"timestamp":"{time}","type":"token_usage_record","payload":{{"model":"gpt-6.3-astra","response_id":"r-{n}-{i}","usage":{{"input_tokens":2500,"cached_input_tokens":1500,"output_tokens":240}}}}}}"#).unwrap();
            }
            fs::write(logs.join(format!("s-{n}.jsonl")), buf).unwrap();
        }
        let mut report = |range| build_usage_history(&homes, range, "codex", &[], &mut cache);
        let start = std::time::Instant::now();
        let warmed = report("today");
        eprintln!("cold {:?} {}", start.elapsed(), warmed.total_requests);
        for range in ["today", "7d", "all"] {
            let mut timings = vec![];
            for _ in 0..9 {
                let start = std::time::Instant::now();
                let result = report(range);
                timings.push(start.elapsed());
                assert_eq!(result.total_requests, match range { "today" => 2_000, "7d" => 14_000, _ => 120_000 });
            }
            timings.sort();
            eprintln!("{range} median {:?} min {:?}", timings[4], timings[0]);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn codex_request_model_and_cost_match_history_and_session_detail() {
        let path = std::env::temp_dir().join(format!(
            "prism-astra-{}-{}.jsonl", std::process::id(), crate::telemetry::now_ms()
        ));
        let stamp = Utc::now().to_rfc3339();
        let rows = [
            serde_json::json!({"timestamp":stamp,"type":"turn_context","payload":{"model":"gpt-6.2-sol"}}),
            serde_json::json!({"timestamp":stamp,"type":"token_usage_record","payload":{
                "model":"gpt-6.3-astra","response_id":"a","usage":{"input_tokens":1000,"cached_input_tokens":500,"output_tokens":100}}}),
            serde_json::json!({"timestamp":stamp,"type":"token_usage_record","payload":{
                "response_id":"b","usage":{"input_tokens":1000}}}),
            serde_json::json!({"timestamp":stamp,"type":"token_usage_record","payload":{
                "model":"gpt-6.3-astra","response_id":"c","service_tier":"priority","usage":{"output_tokens":100}}}),
        ];
        fs::write(&path, rows.iter().map(Value::to_string).collect::<Vec<_>>().join("\n")).unwrap();
        let mut events = Vec::new();
        assert!(collect_codex_events(&path, &mut events));
        let (detail, _) = crate::telemetry::parse_codex_session_detail(&path).unwrap();
        fs::remove_file(path).unwrap();
        assert_eq!(detail.summary.model.as_deref(), Some("gpt-6.3-astra"));
        assert_eq!(events.len(), 3);
        assert_eq!(detail.model_calls.len(), 3);
        for ((event, call), expected) in events.iter().zip(&detail.model_calls).zip([0.0082, 0.002, 0.008]) {
            assert_eq!(event.api_usd, Some(expected));
            assert_eq!(call.api_estimated_usd, event.api_usd);
            assert_eq!(call.model.as_deref(), Some(event.model.as_str()));
        }
    }

    #[test]
    fn codex_history_deduplicates_rollouts_across_restarts() {
        let dir = std::env::temp_dir().join(format!("prism-history-restart-{}", crate::telemetry::now_ms()));
        let logs = dir.join("sessions");
        fs::create_dir_all(&logs).unwrap();
        let db = dir.join("usage.sqlite");
        let homes = HashMap::from([("codex".into(), dir.to_string_lossy().into_owned())]);
        let time = Utc::now().to_rfc3339();
        let meta = |id, ordinal| serde_json::json!({"timestamp":time,"type":"session_meta","payload":{"id":id,"subagent_history_start_ordinal":ordinal}});
        let usage = |key, ordinal, output| serde_json::json!({"timestamp":time,"type":"token_usage_record","ordinal":ordinal,"payload":{"response_id":key,"thread_id":"owner","usage":{"output_tokens":output}}});
        let write = |name: &str, rows: &[Value]| fs::write(logs.join(name),
            rows.iter().map(Value::to_string).collect::<Vec<_>>().join("\n")).unwrap();
        write("a.jsonl", &[meta("child", 5), meta("copied", 1), usage("inherited", 3, 100), usage("r1", 6, 7)]);
        write("b.jsonl", &[meta("owner", 0), usage("r1", 2, 7), usage("r2", 3, 9)]);
        let scan = || build_usage_history(&homes, "today", "codex", &[], &mut HistoryFileCache::with_disk(db.clone()));
        for _ in 0..2 {
            let report = scan();
            assert_eq!((report.total_requests, report.total_output_tokens), (2, 16));
        }
        fs::remove_file(logs.join("b.jsonl")).unwrap();
        assert_eq!(scan().total_output_tokens, 7);
        write("a.jsonl", &[meta("child", 5), usage("edited", 8, 18)]);
        assert_eq!(scan().total_output_tokens, 18);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn calendar_preserves_ownership_across_ranges_and_drops_deleted_sources() {
        let dir = std::env::temp_dir().join(format!("prism-calendar-{}", crate::telemetry::now_ms()));
        let logs = dir.join("sessions");
        fs::create_dir_all(&logs).unwrap();
        let homes = HashMap::from([
            ("codex".into(), dir.to_string_lossy().into_owned()),
            ("claude-code".into(), dir.to_string_lossy().into_owned()),
        ]);
        let today = Local::now().date_naive();
        let usage = |days: i64, id: &str, output: u64| {
            let noon = (today - ChronoDuration::days(days))
                .and_hms_opt(12, 0, 0).unwrap().and_local_timezone(Local).unwrap();
            serde_json::json!({"timestamp":noon.to_rfc3339(),"type":"token_usage_record",
                "payload":{"response_id":id, "usage":{"output_tokens":output}}}).to_string()
        };
        fs::write(logs.join("a.jsonl"), usage(12, "dup", 1)).unwrap();
        fs::write(logs.join("b.jsonl"), [
            usage(0, "one", 10), usage(0, "dup", 1000), usage(0, "two", 20),
            usage(2, "prior", 5), usage(1, "previous", 15), usage(0, "three", 30),
        ].join("\n")).unwrap();
        let db = dir.join("usage.sqlite");
        let mut cache = HistoryFileCache::with_disk(db.clone());
        let mut scan = |range, source| build_usage_history(&homes, range, source, &[], &mut cache);
        let current = scan("today", "codex");
        assert_eq!((current.total_requests, current.total_output_tokens), (3, 60));
        assert_eq!(current.output_delta_pct, Some(300.0));
        let previous = scan("yesterday", "codex");
        assert_eq!((previous.total_output_tokens, previous.today_output_tokens), (15, 60));
        assert_eq!(previous.output_delta_pct, Some(200.0));
        assert_eq!(scan("all", "codex").total_output_tokens, 81);
        assert_eq!(scan("all", "claude-code").total_requests, 0);
        assert_eq!(scan("today", "codex").total_output_tokens, 60);
        fs::remove_file(logs.join("a.jsonl")).unwrap();
        assert_eq!(scan("today", "codex").total_output_tokens, 1060);
        let rows: usize = rusqlite::Connection::open(&db).unwrap().query_row(
            "SELECT COUNT(*) FROM history_v1 WHERE provider = 'codex'", [], |r| r.get(0)
        ).unwrap();
        assert_eq!(rows, 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_model_price_can_be_set_and_removed_without_reparsing_history() {
        use crate::reference_prices::{load, save, ReferencePrice};
        let dir = std::env::temp_dir().join(format!("prism-price-history-{}", crate::telemetry::now_ms()));
        let logs = dir.join("sessions");
        fs::create_dir_all(&logs).unwrap();
        let stamp = Utc::now().to_rfc3339();
        let rows = [
            serde_json::json!({"timestamp":stamp,"type":"turn_context","payload":{"model":"codex-auto-review"}}),
            serde_json::json!({"timestamp":stamp,"type":"token_usage_record","payload":{"response_id":"r","usage":{"input_tokens":1000000,"cached_input_tokens":500000,"output_tokens":100000}}}),
        ];
        fs::write(logs.join("row.jsonl"),rows.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n")).unwrap();
        let homes = HashMap::from([("codex".into(), dir.to_string_lossy().into_owned())]);
        let mut cache = HistoryFileCache::default();
        let prefs = dir.join("references.sqlite");
        let scan = |cache: &mut HistoryFileCache| build_usage_history(&homes,"today","codex",&[],cache);
        assert_eq!(scan(&mut cache).unpriced_requests, 1);
        let rate = ReferencePrice { input: 2.0, output: 4.0, cache_read: 0.5, cache_write: 3.0 };
        save(&prefs, "CODEX-AUTO-REVIEW", Some(rate)).unwrap();
        cache.reference_prices = load(&prefs).unwrap();
        let report = scan(&mut cache);
        assert_eq!((report.unpriced_requests,report.models[0].reference_requests,report.total_api_estimated_usd),(0,1,1.65));
        save(&prefs, "codex-auto-review", None).unwrap();
        cache.reference_prices = load(&prefs).unwrap();
        assert_eq!(scan(&mut cache).unpriced_requests, 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[ignore = "reads real Codex rollouts, requires a dedicated benchmark cache path"]
    fn benchmark_local_codex_restart() {
        let db = PathBuf::from(std::env::var_os("PRISM_BENCH_DB").unwrap());
        for phase in ["first", "restart"] {
            let start = std::time::Instant::now();
            let report = build_usage_history(&HashMap::new(), "all", "codex", &[],
                &mut HistoryFileCache::with_disk(db.clone()));
            eprintln!("{phase} {:?}: {} requests, {} in, {} out", start.elapsed(),
                report.total_requests, report.total_input_tokens, report.total_output_tokens);
        }
    }

    #[test]
    #[ignore = "reads local usage ledgers and logs for an explicit cutoff"]
    fn reconcile_six_local_sources() {
        let cutoff: NaiveDate = std::env::var("PRISM_AUDIT_END").unwrap().parse().unwrap();
        let report = build_usage_history(&HashMap::new(),"all","all",&[],&mut HistoryFileCache::default());
        for model in &report.models { eprintln!("coverage {:?}: {}, {:?}", model.model, model.requests, (model.api_estimated_usd, &model.providers, model.unpriced_requests)); }
        let mut totals = BTreeMap::new();
        for day in report.daily.into_iter().filter(|d| d.date <= cutoff.to_string()) {
            if day.date == cutoff.to_string() { eprintln!("local cutoff day {}: requests {}, input {}, output {}, read {}, write {}", day.date,day.requests,day.input_tokens,day.output_tokens,day.cache_read_tokens,day.cache_write_tokens); }
            if day.date == cutoff.to_string() {
                eprintln!("USD {:.2}, {} unpriced; by provider {:?}; models {:?}", day.api_estimated_usd, day.unpriced_requests, day.by_provider, day.top_models);
            }
            for slice in day.by_provider {
                let row = totals.entry(slice.provider).or_insert((0u64,0u64,0usize));
                row.0 += slice.input_tokens; row.1 += slice.output_tokens; row.2 += slice.requests;
            }
        }
        eprintln!("PrismDeck {totals:?}");
    }

    #[test]
    fn helium_history_matches_across_antigravity_and_gemini_cli() {
        let base = std::env::temp_dir().join(format!("prism-helium-{}-{}", std::process::id(), crate::telemetry::now_ms()));
        let logs = base.join("brain/test/.system_generated/logs");
        fs::create_dir_all(&logs).unwrap();
        let ag = logs.join("transcript.jsonl");
        let cli = base.join("session.json");
        let stamp = "2026-12-21T00:00:00Z";
        fs::write(&ag, serde_json::json!({"type":"PLANNER_RESPONSE","step_index":1,
            "created_at":stamp,"model":"gemini-helium-tiered-xhigh","input_tokens":2000,
            "cache_read_tokens":8000,"output_tokens":1000}).to_string()).unwrap();
        fs::write(&cli, serde_json::json!({"sessionId":"test","messages":[{"type":"gemini",
            "timestamp":stamp,"model":"models/gemini-helium",
            "tokens":{"input":10000,"cached":8000,"output":900,"thoughts":100}}]}).to_string()).unwrap();
        let mut rows = Vec::new();
        collect_antigravity_events(&ag, &mut rows);
        collect_gemini_cli_events(&cli, &mut rows);
        fs::remove_dir_all(base).unwrap();
        assert_eq!(rows.len(), 2);
        for row in rows {
            assert_eq!((row.input_tokens, row.cache_read_tokens, row.output_tokens), (10000, 8000, 1000));
            assert_eq!(row.api_usd, Some(0.0111));
            assert_eq!(row.cache_saved_usd, Some(0.0114));
        }
    }

    #[test]
    fn terminal_antigravity_errors_retain_billed_usage() {
        let mut row = serde_json::json!({"type":"PLANNER_RESPONSE","status":"ERROR",
            "input_tokens":12,"cache_read_tokens":100,"cache_write_tokens":3,"output_tokens":7});
        assert_eq!(crate::harnesses::antigravity_usage(&row), Some((115,7,100,3)));
        row["status"] = "GENERATING".into();
        assert!(crate::harnesses::antigravity_usage(&row).is_none());
    }

    #[test]
    fn effort_inference_matches_model_tiers() {
        assert_eq!(infer_effort("gemini-4-neon-xhigh", None, false), "xhigh");
        assert_eq!(infer_effort("gpt-6.2-astra", Some("ultra"), false), "ultra");
        assert_eq!(infer_effort("gemini-2.5-flash", None, false), "low");
        assert_eq!(infer_effort("unknown-custom", None, false), "unrecorded");
    }

    #[test]
    fn histories_include_archives_and_more_than_sixty_codex_rollouts() {
        let root =
            std::env::temp_dir().join(format!("prism-codex-range-{}", crate::telemetry::now_ms()));
        let current = root.join("sessions/2026/01/01");
        let archived = root.join("archived_sessions");
        fs::create_dir_all(&current).unwrap();
        fs::create_dir_all(&archived).unwrap();
        let stamp = Utc::now().to_rfc3339();
        let text =
            serde_json::json!({"type":"response_item", "payload":{"content":"x".repeat(16384)}});
        let record = serde_json::json!({
            "type":"event_msg","timestamp":stamp,
            "payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":20},"last_token_usage":{"input_tokens":12,"output_tokens":8}}}
        });
        let contents = format!("{text}\n{record}\n");
        for n in 0..65 {
            let dir = if n == 64 { &archived } else { &current };
            fs::write(dir.join(format!("rollout-{n}.jsonl")), &contents).unwrap();
        }
        let homes = HashMap::from([("codex".to_owned(), root.to_string_lossy().into_owned())]);
        let start = std::time::Instant::now();
        let mut cache = HistoryFileCache::default();
        let cold = build_usage_history(&homes, "today", "codex", &[], &mut cache);
        let cold_time = start.elapsed();
        let start = std::time::Instant::now();
        let warm = build_usage_history(&homes, "7d", "codex", &[], &mut cache);
        eprintln!(
            "65 synthetic rollouts, {} bytes: cold {cold_time:?}, cached {:?}",
            65 * contents.len(),
            start.elapsed()
        );
        assert_eq!(cold.total_requests, 65);
        assert_eq!(warm.total_output_tokens, 65 * 8);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unchanged_history_is_reused_and_rewrites_replace_previous_usage() {
        let dir =
            std::env::temp_dir().join(format!("prism-history-{}", crate::telemetry::now_ms()));
        let project = dir.join("projects/test");
        fs::create_dir_all(&project).unwrap();
        let path = project.join("session.jsonl");
        let stamp = Utc::now().to_rfc3339();
        let message = |out: u64| {
            serde_json::json!({
                "type": "assistant", "timestamp": stamp,
                "message": {"id":"reply", "model":"claude-sonnet", "usage":{"input_tokens":12, "output_tokens":out}}
            })
        };
        fs::write(&path, format!("{}\n{}", message(2), message(8))).unwrap();
        let homes = HashMap::from([("claude-code".to_owned(), dir.to_string_lossy().into_owned())]);
        let provider = "claude-code";
        let mut cache = HistoryFileCache::default();
        let cold = build_usage_history(&homes, "today", provider, &[], &mut cache);
        assert_eq!((cold.total_requests, cold.total_output_tokens), (1, 8));
        assert_eq!(cold.agents[0].session_id, "session");
        assert_eq!(cold.agents[0].output_tokens, 8);
        let mut source = || {
            historical_sources(&|_| dir.clone(), provider, &mut cache)
                .pop()
                .unwrap()
                .1
        };
        let first = source();
        assert!(Arc::ptr_eq(&first, &source()));
        fs::write(&path, message(123).to_string()).unwrap();
        assert!(!Arc::ptr_eq(&first, &source()));
        let updated = build_usage_history(&homes, "7d", provider, &[], &mut cache);
        assert_eq!(
            (updated.total_requests, updated.total_output_tokens),
            (1, 123)
        );
        fs::remove_file(&path).unwrap();
        assert_eq!(
            build_usage_history(&homes, "today", provider, &[], &mut cache).total_requests,
            0
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn codex_subagent_parent_id_is_extracted_honestly() {
        let root =
            std::env::temp_dir().join(format!("prism-parent-test-{}", crate::telemetry::now_ms()));
        let dir = root.join("sessions/2026/12/03");
        fs::create_dir_all(&dir).unwrap();
        let stamp = Utc::now().to_rfc3339();
        let parent_meta = serde_json::json!({
            "type": "session_meta",
            "timestamp": stamp,
            "payload": { "id": "parent-thread", "cwd": "E:/proj" }
        });
        let child_meta = serde_json::json!({
            "type": "session_meta",
            "timestamp": stamp,
            "payload": {
                "id": "child-thread",
                "cwd": "E:/proj",
                "source": { "subagent": { "thread_spawn": { "parent_thread_id": "parent-thread" } } }
            }
        });
        let usage = serde_json::json!({
            "type": "event_msg",
            "timestamp": stamp,
            "payload": {
                "type": "token_count",
                "info": {
                    "total_token_usage": { "total_tokens": 30 },
                    "last_token_usage": { "input_tokens": 20, "output_tokens": 10 }
                }
            }
        });
        fs::write(dir.join("parent.jsonl"), format!("{parent_meta}\n{usage}\n")).unwrap();
        fs::write(dir.join("child.jsonl"), format!("{child_meta}\n{usage}\n")).unwrap();
        let homes = HashMap::from([("codex".to_owned(), root.to_string_lossy().into_owned())]);
        let mut cache = HistoryFileCache::default();
        let report = build_usage_history(&homes, "today", "codex", &[], &mut cache);
        let parent = report.agents.iter().find(|a| a.session_id == "parent-thread").unwrap();
        let child = report.agents.iter().find(|a| a.session_id == "child-thread").unwrap();
        assert_eq!(parent.parent_id, None);
        assert!(!parent.is_subagent);
        assert_eq!(child.parent_id.as_deref(), Some("parent-thread"));
        assert!(child.is_subagent);
        fs::remove_dir_all(root).unwrap();
    }
}
