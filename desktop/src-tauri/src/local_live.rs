use crate::antigravity_models::{self, AntigravityPhase};
use crate::harnesses::default_home_for;
use crate::history::history_paths;
use crate::telemetry::{now_ms, LiveSpeedState, MetricProvenance};
use notify::{RecursiveMode, Watcher};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant, SystemTime};

const SOURCES: [&str; 5] = ["codex", "antigravity", "dsh", "claude-code", "gemini-cli"];
const MAX_CHUNK: u64 = 4 * 1024 * 1024;
const WINDOW_MS: i64 = 3_000;
const RETENTION_MS: i64 = 30 * 60 * 1_000;
const AGENT_RECENT_MS: i64 = 10 * 60 * 1_000;
const PHASE_STALE_MS: i64 = 5 * 60 * 1_000;
// Historic averages are only a short bridge between log records. A missed
// completion must not keep contributing a constant estimated rate for minutes.
const GENERATION_SILENCE_MS: i64 = 8_000;
const MAX_RESPONSE_DURATION_MS: i64 = 15 * 60 * 1_000;
const MIN_RESPONSE_DURATION_MS: i64 = 500;
const ACTIVE_TICK: Duration = Duration::from_millis(200);
const FILE_POLL: Duration = Duration::from_secs(1);
const AGY_READ_INTERVAL: Duration = Duration::from_millis(250);
const OPENCODE_READ_INTERVAL: Duration = Duration::from_millis(300);

#[derive(Clone, Debug, PartialEq, Eq)]
enum LivePhase {
    Idle,
    Generating { start_ms: i64, activity_ms: i64 },
    Tools { tool_name: Option<String> },
}

impl Default for LivePhase {
    fn default() -> Self {
        Self::Idle
    }
}

#[derive(Clone, Debug)]
struct TimedResponse {
    key: String,
    model: Option<String>,
    start_ms: i64,
    end_ms: i64,
    output_tokens: u64,
    ttft_ms: Option<u64>,
}

impl TimedResponse {
    fn duration_ms(&self) -> i64 {
        (self.end_ms - self.start_ms).max(MIN_RESPONSE_DURATION_MS)
    }
}

#[derive(Default)]
struct Turn {
    id: Option<String>,
    claude_sidechain: bool,
    title: Option<String>,
    model: Option<String>,
    start: Option<i64>,
    first_output_ms: Option<i64>,
    streaming: bool,
    last_tool_name: Option<String>,
    usage: crate::codex_log::Usage,
    scope: crate::codex_log::RolloutScope,
    turn_tokens: u64,
    phase: LivePhase,
    last_line_ms: i64,
    last_ttft_ms: Option<u64>,
    responses: Vec<TimedResponse>,
    response_pos: HashMap<String, usize>,
    claude_seen: HashMap<String, (Option<i64>, Option<i64>, u64)>,
    seq: u64,
}

impl Turn {
    fn upsert_response(&mut self, resp: TimedResponse) {
        if let Some(&idx) = self.response_pos.get(&resp.key) {
            if let Some(slot) = self.responses.get_mut(idx) {
                slot.end_ms = slot.end_ms.max(resp.end_ms);
                slot.output_tokens = slot.output_tokens.max(resp.output_tokens);
                if resp.model.is_some() {
                    slot.model = resp.model;
                }
                if resp.ttft_ms.is_some() {
                    slot.ttft_ms = resp.ttft_ms;
                }
                return;
            }
        }
        let idx = self.responses.len();
        self.response_pos.insert(resp.key.clone(), idx);
        self.responses.push(resp);
    }

    fn prune(&mut self, now: i64) {
        let cutoff = now - RETENTION_MS;
        // A long-lived Claude session may stream multiple updates per message.
        // The dedup map should expire with the responses it belongs to.
        self.claude_seen
            .retain(|_, (_, first, _)| first.is_some_and(|at| at >= cutoff));
        if self.responses.iter().any(|r| r.end_ms < cutoff) {
            self.responses.retain(|r| r.end_ms >= cutoff);
            self.response_pos.clear();
            for (idx, r) in self.responses.iter().enumerate() {
                self.response_pos.insert(r.key.clone(), idx);
            }
        }
    }

    fn active_phase(&self, now: i64) -> bool {
        // Metadata and housekeeping lines must not renew an output estimate.
        let (last, limit) = match self.phase {
            LivePhase::Idle => return false,
            LivePhase::Generating { activity_ms, .. } => (activity_ms, GENERATION_SILENCE_MS),
            LivePhase::Tools { .. } => (self.last_line_ms, PHASE_STALE_MS),
        };
        last > 0 && (-1000..limit).contains(&now.saturating_sub(last))
    }

    fn record(&mut self, provider: &str, v: &Value) {
        // Gemini CLI JSONL patch records wrap messages in `{"$set": {"messages": [...]}}`.
        if provider == "gemini-cli" {
            if let Some(id) = v["sessionId"].as_str() {
                self.id = Some(id.into());
            }
            if let Some(msgs) = v.pointer("/$set/messages").and_then(Value::as_array) {
                for m in msgs {
                    self.record("gemini-cli", m);
                }
                return;
            }
        }
        let kind = v["type"].as_str().unwrap_or("");
        let p = &v["payload"];
        let at = v["time"].as_i64().or_else(|| {
            v["timestamp"]
                .as_str()
                .or_else(|| v["created_at"].as_str())
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|t| t.timestamp_millis())
        });
        if provider == "codex" && !self.scope.accepts(v, at) {
            return;
        }
        if provider == "claude-code" {
            self.claude_sidechain |= v["isSidechain"].as_bool() == Some(true);
        }
        if let Some(id) = v["sessionId"]
            .as_str()
            .or_else(|| (kind == "session_meta").then(|| p["id"].as_str()).flatten())
            .or_else(|| (kind == "session").then(|| v["id"].as_str()).flatten())
        {
            self.id = Some(id.into());
        }
        if let Some(model) = v["model"]
            .as_str()
            .or_else(|| v.pointer("/message/model")?.as_str())
            .or_else(|| p["model"].as_str())
            .or_else(|| v.pointer("/data/message/source/model")?.as_str())
            .or_else(|| v.pointer("/data/header/config/model")?.as_str())
        {
            if !model.trim().is_empty() {
                self.model = Some(model.into());
            }
        }
        let Some(at) = at else { return };
        self.last_line_ms = self.last_line_ms.max(at);

        match provider {
            "codex" => self.record_codex(v, kind, p, at),
            "claude-code" => self.record_claude(v, kind, at),
            "dsh" => self.record_dsh(v, kind, at),
            "antigravity" => self.record_antigravity(v, kind, at),
            "gemini-cli" => self.record_gemini(v, kind, at),
            _ => {}
        }
    }

    fn record_codex(&mut self, v: &Value, kind: &str, p: &Value, at: i64) {
        let subtype = p["type"].as_str().unwrap_or("");
        if kind == "event_msg" && matches!(subtype, "task_started" | "user_message") {
            if !self.streaming {
                self.start = Some(at);
            }
            if subtype == "task_started" {
                self.turn_tokens = 0;
            }
            self.phase = LivePhase::Generating {
                start_ms: self.start.unwrap_or(at),
                activity_ms: at,
            };
            return;
        }
        if kind == "event_msg" && matches!(subtype, "task_complete" | "turn_aborted") {
            // Optional explicit task_complete duration_ms + turn_tokens fallback when no intermediate usage emitted.
            if subtype == "task_complete" && self.turn_tokens > 0 {
                if let Some(dur) = p["duration_ms"].as_i64().filter(|&d| d > 0 && d <= MAX_RESPONSE_DURATION_MS) {
                    let ttft = p["time_to_first_token_ms"].as_u64();
                    if ttft.is_some() {
                        self.last_ttft_ms = ttft;
                    }
                    // Replace latest turn-level estimate if we have a single response in this turn.
                    if let Some(last) = self.responses.last_mut() {
                        if last.output_tokens == self.turn_tokens && (at - last.end_ms).abs() <= 2_000 {
                            last.start_ms = at - dur.max(MIN_RESPONSE_DURATION_MS);
                            last.end_ms = at;
                            if ttft.is_some() {
                                last.ttft_ms = ttft;
                            }
                        }
                    }
                }
            }
            self.phase = LivePhase::Idle;
            self.start = None;
            self.first_output_ms = None;
            self.streaming = false;
            return;
        }
        if kind == "event_msg" && subtype == "item_completed" {
            let item_start = p["started_at_ms"].as_i64().unwrap_or(at);
            if !self.streaming {
                self.start = Some(self.start.map_or(item_start, |s| s.min(item_start)));
                self.first_output_ms = Some(at);
                if let Some(s) = self.start.filter(|&s| at >= s) {
                    self.last_ttft_ms = Some((at - s) as u64);
                }
            }
            self.streaming = true;
            self.phase = LivePhase::Generating {
                start_ms: self.start.unwrap_or(item_start),
                activity_ms: at,
            };
            return;
        }
        if kind == "response_item" {
            let role = p["role"].as_str().unwrap_or("");
            let is_input = subtype.ends_with("_output")
                || (subtype == "message" && matches!(role, "user" | "developer" | "system"));
            let is_tool_call = subtype.ends_with("_call");
            let is_output = subtype == "reasoning"
                || is_tool_call
                || (subtype == "message" && role == "assistant");
            if is_input {
                self.last_tool_name = None;
                if !self.streaming {
                    self.start = Some(at);
                }
                self.phase = LivePhase::Generating {
                    start_ms: self.start.unwrap_or(at),
                    activity_ms: at,
                };
                return;
            }
            if is_output {
                if is_tool_call {
                    self.last_tool_name = p["name"].as_str().map(str::to_owned);
                } else if subtype == "message" && role == "assistant" {
                    self.last_tool_name = None;
                }
                if !self.streaming {
                    self.first_output_ms = Some(at);
                    if let Some(s) = self.start.filter(|&s| at >= s) {
                        self.last_ttft_ms = Some((at - s) as u64);
                    }
                }
                self.streaming = true;
                self.phase = LivePhase::Generating {
                    start_ms: self.start.unwrap_or(at),
                    activity_ms: at,
                };
                return;
            }
            return;
        }
        if kind == "token_usage_record" || (kind == "event_msg" && subtype == "token_count") {
            // Do not filter by self.id so valid cross-thread rollout records are counted (same as history.rs).
            if let Some(u) = self.usage.event(v, None) {
                let out_tok = u["output_tokens"].as_u64().unwrap_or(0);
                self.turn_tokens = self.turn_tokens.saturating_add(out_tok);
                if out_tok > 0 {
                    if let Some(start_ms) = self.start.filter(|&s| at >= s && at - s <= MAX_RESPONSE_DURATION_MS) {
                        let ttft = self
                            .first_output_ms
                            .filter(|&f| self.streaming && f >= start_ms)
                            .map(|f| (f - start_ms) as u64);
                        if ttft.is_some() {
                            self.last_ttft_ms = ttft;
                        }
                        self.seq += 1;
                        let key = if kind == "token_usage_record" {
                            p["response_id"]
                                .as_str()
                                .map(str::to_owned)
                                .unwrap_or_else(|| format!("codex:{}:{at}:{}", self.id.as_deref().unwrap_or(""), self.seq))
                        } else {
                            p.pointer("/info/total_token_usage/total_tokens")
                                .and_then(Value::as_u64)
                                .map(|n| format!("legacy:{}:{n}", self.id.as_deref().unwrap_or("")))
                                .unwrap_or_else(|| format!("legacy:{}:{at}:{}", self.id.as_deref().unwrap_or(""), self.seq))
                        };
                        self.upsert_response(TimedResponse {
                            key,
                            model: self.model.clone(),
                            start_ms: at - (at - start_ms).max(MIN_RESPONSE_DURATION_MS),
                            end_ms: at,
                            output_tokens: out_tok,
                            ttft_ms: ttft,
                        });
                    }
                }
                self.start = Some(at);
                self.first_output_ms = None;
                self.streaming = false;
                self.phase = LivePhase::Tools {
                    tool_name: self.last_tool_name.take(),
                };
            }
        }
    }

    fn record_claude(&mut self, v: &Value, kind: &str, at: i64) {
        if kind == "api-request" {
            self.start = Some(at);
            self.phase = LivePhase::Generating { start_ms: at, activity_ms: at };
            return;
        }
        if kind == "user" {
            let interrupted = v.pointer("/message/content").is_some_and(|c| {
                c.as_str().is_some_and(|s| s.starts_with("[Request interrupted by user"))
                    || c.as_array().is_some_and(|arr| {
                        arr.iter().any(|b| {
                            b["text"]
                                .as_str()
                                .is_some_and(|s| s.starts_with("[Request interrupted by user"))
                        })
                    })
            });
            if interrupted || v["toolEndsTurn"].as_bool() == Some(true) {
                self.phase = LivePhase::Idle;
                self.start = None;
            } else {
                self.start = Some(self.start.unwrap_or(at));
                self.phase = LivePhase::Generating {
                    start_ms: self.start.unwrap_or(at),
                    activity_ms: at,
                };
            }
            return;
        }
        if kind == "assistant" {
            if v.pointer("/message/model").and_then(Value::as_str) == Some("<synthetic>") {
                if v["isApiErrorMessage"].as_bool() == Some(true) {
                    self.phase = LivePhase::Idle;
                    self.start = None;
                }
                return;
            }
            let key = v
                .pointer("/message/id")
                .and_then(Value::as_str)
                .or_else(|| v["requestId"].as_str())
                .or_else(|| v["uuid"].as_str())
                .map(|s| format!("claude:{s}"))
                .unwrap_or_else(|| {
                    self.seq += 1;
                    format!("claude:{at}:{}", self.seq)
                });
            let out_tok = v
                .pointer("/message/usage/output_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let entry = self.claude_seen.entry(key.clone()).or_insert_with(|| {
                let st = self.start.take();
                (st, Some(at), 0)
            });
            entry.2 = entry.2.max(out_tok);
            let (start_opt, first_opt, max_out) = *entry;
            let stop_reason = v.pointer("/message/stop_reason").and_then(Value::as_str);
            let tool_name = v
                .pointer("/message/content")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter()
                        .find(|b| b["type"] == "tool_use")
                        .and_then(|b| b["name"].as_str())
                        .map(str::to_owned)
                });
            if max_out > 0 {
                if let Some(s) = start_opt.filter(|&s| at >= s && at - s <= MAX_RESPONSE_DURATION_MS) {
                    let ttft = first_opt.filter(|&f| f >= s).map(|f| (f - s) as u64);
                    if ttft.is_some() {
                        self.last_ttft_ms = ttft;
                    }
                    self.upsert_response(TimedResponse {
                        key,
                        model: self.model.clone(),
                        start_ms: at - (at - s).max(MIN_RESPONSE_DURATION_MS),
                        end_ms: at,
                        output_tokens: max_out,
                        ttft_ms: ttft,
                    });
                }
            }
            self.phase = match stop_reason {
                Some("tool_use") => LivePhase::Tools { tool_name },
                None if tool_name.is_some() => LivePhase::Tools { tool_name },
                None | Some("pause_turn") => LivePhase::Generating {
                    start_ms: start_opt.unwrap_or(at),
                    activity_ms: at,
                },
                Some(_) => LivePhase::Idle,
            };
        }
    }

    fn record_dsh(&mut self, v: &Value, kind: &str, at: i64) {
        match kind {
            "step/start" | "user/message" | "tool/result" => {
                self.start = Some(at);
                self.phase = LivePhase::Generating { start_ms: at, activity_ms: at };
            }
            "turn/end" => {
                self.start = None;
                self.phase = LivePhase::Idle;
            }
            "assistant/message" => {
                let out_tok = v
                    .pointer("/data/usage/outputTokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if out_tok > 0 {
                    if let Some(s) = self.start.filter(|&s| at >= s && at - s <= MAX_RESPONSE_DURATION_MS) {
                        self.seq += 1;
                        let key = v
                            .pointer("/data/message/id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(|s| format!("dsh:message:{s}"))
                            .unwrap_or_else(|| format!("dsh:{}:{at}:{}", self.id.as_deref().unwrap_or(""), self.seq));
                        self.upsert_response(TimedResponse {
                            key,
                            model: self.model.clone(),
                            start_ms: at - (at - s).max(MIN_RESPONSE_DURATION_MS),
                            end_ms: at,
                            output_tokens: out_tok,
                            ttft_ms: None,
                        });
                    }
                }
                self.start = None;
                let tool_name = v
                    .pointer("/data/message/content")
                    .and_then(Value::as_array)
                    .and_then(|arr| {
                        arr.iter()
                            .find(|b| b["type"] == "tool-call")
                            .and_then(|b| b["toolName"].as_str().or_else(|| b["name"].as_str()))
                            .map(str::to_owned)
                    });
                self.phase = if tool_name.is_some() {
                    LivePhase::Tools { tool_name }
                } else {
                    LivePhase::Idle
                };
            }
            _ => {}
        }
    }

    fn record_antigravity(&mut self, v: &Value, kind: &str, at: i64) {
        if matches!(kind, "USER_INPUT" | "SYSTEM_MESSAGE" | "GENERIC") {
            self.start = Some(at);
            self.phase = LivePhase::Generating { start_ms: at, activity_ms: at };
            return;
        }
        if kind == "PLANNER_RESPONSE" {
            let out_tok = v["output_tokens"].as_u64().unwrap_or(0);
            if out_tok > 0 {
                if let Some(s) = self.start.filter(|&s| at >= s && at - s <= MAX_RESPONSE_DURATION_MS) {
                    self.seq += 1;
                    let key = v["step_index"]
                        .as_u64()
                        .map(|n| format!("agy:{}:{n}", self.id.as_deref().unwrap_or("")))
                        .unwrap_or_else(|| format!("agy:{}:{at}:{}", self.id.as_deref().unwrap_or(""), self.seq));
                    self.upsert_response(TimedResponse {
                        key,
                        model: self.model.clone(),
                        start_ms: at - (at - s).max(MIN_RESPONSE_DURATION_MS),
                        end_ms: at,
                        output_tokens: out_tok,
                        ttft_ms: None,
                    });
                }
            }
            // Keep start rolling for consecutive multi-step tool calls in transcript fallback.
            self.start = Some(at);
            self.phase = LivePhase::Idle;
        }
    }

    fn record_gemini(&mut self, v: &Value, kind: &str, at: i64) {
        if kind == "user" {
            self.start = Some(at);
            self.phase = LivePhase::Generating { start_ms: at, activity_ms: at };
            return;
        }
        if kind == "gemini" {
            let out_tok = v
                .get("tokens")
                .map(|t| t["output"].as_u64().unwrap_or(0) + t["thoughts"].as_u64().unwrap_or(0))
                .unwrap_or(0);
            if out_tok > 0 {
                if let Some(s) = self.start.filter(|&s| at >= s && at - s <= MAX_RESPONSE_DURATION_MS) {
                    self.seq += 1;
                    let key = v["id"]
                        .as_str()
                        .map(|id| format!("gemini:{}:{id}", self.id.as_deref().unwrap_or("")))
                        .unwrap_or_else(|| format!("gemini:{}:{at}:{}", self.id.as_deref().unwrap_or(""), self.seq));
                    self.upsert_response(TimedResponse {
                        key,
                        model: self.model.clone(),
                        start_ms: at - (at - s).max(MIN_RESPONSE_DURATION_MS),
                        end_ms: at,
                        output_tokens: out_tok,
                        ttft_ms: None,
                    });
                }
            }
            self.start = Some(at);
            let pending_tool = v["toolCalls"].as_array().and_then(|arr| {
                arr.iter()
                    .find(|tc| !matches!(tc["status"].as_str(), Some("success" | "error" | "cancelled")))
                    .and_then(|tc| tc["name"].as_str())
                    .map(str::to_owned)
            });
            self.phase = if pending_tool.is_some() {
                LivePhase::Tools {
                    tool_name: pending_tool,
                }
            } else {
                LivePhase::Idle
            };
        }
    }
}

#[derive(Default)]
struct Cursor {
    stamp: Option<(SystemTime, u64)>,
    wal_stamp: Option<(SystemTime, u64)>,
    last_db_read: Option<Instant>,
    dirty: bool,
    offset: u64,
    turn: Turn,
    skip_line: bool,
    pending_frame: Vec<u8>,
}

impl Cursor {
    fn refresh(&mut self, source: &str, path: &Path, now: i64, poll: bool) -> Option<()> {
        // A write to another session (or a 200ms display tick) needs no filesystem work.
        if !poll && !self.dirty {
            return None;
        }
        let is_db = source == "antigravity" && path.extension().is_some_and(|e| e == "db");
        if is_db && self.last_db_read.is_some_and(|t| t.elapsed() < AGY_READ_INTERVAL) {
            // Keep the notification pending, including writes with identical WAL stamps.
            return None;
        }
        let dirty = std::mem::take(&mut self.dirty);
        let meta = fs::metadata(path).ok()?;
        let stamp = (meta.modified().ok()?, meta.len());
        if is_db {
            let wal = fs::metadata(path.with_extension("db-wal"))
                .ok()
                .and_then(|m| Some((m.modified().ok()?, m.len())));
            let unchanged = self.stamp == Some(stamp) && self.wal_stamp == wal;
            if unchanged && !dirty && !self.turn.active_phase(now) {
                return None;
            }
            self.last_db_read = Some(Instant::now());
            let Ok(db_state) = antigravity_models::read_live_db_state(path, now - RETENTION_MS) else {
                // Retry a transient read failure on the fallback sweep, even for equal stamps.
                self.stamp = None;
                return None;
            };
            self.turn.id = Some(db_state.session_id);
            if db_state.latest_model.is_some() {
                self.turn.model = db_state.latest_model;
            }
            self.turn.last_line_ms = self.turn.last_line_ms.max(db_state.last_line_ms);
            self.turn.phase = match db_state.phase {
                AntigravityPhase::Generating(start) => LivePhase::Generating {
                    start_ms: start.unwrap_or(db_state.last_line_ms),
                    activity_ms: db_state.last_line_ms,
                },
                AntigravityPhase::Tools => LivePhase::Tools { tool_name: None },
                AntigravityPhase::Idle => LivePhase::Idle,
            };
            for r in db_state.recent_responses {
                self.turn.upsert_response(TimedResponse {
                    key: r.key,
                    model: r.model,
                    start_ms: r.start_ms,
                    end_ms: r.end_ms,
                    output_tokens: r.output_tokens,
                    ttft_ms: None,
                });
            }
            self.stamp = Some(stamp);
            self.wal_stamp = wal;
            return Some(());
        }

        if self.stamp == Some(stamp) && !dirty {
            return None;
        }
        let mut file = File::open(path).ok()?;
        if (source == "dsh" && path.extension().is_some_and(|e| e == "zstd"))
            || (source == "codex" && path.extension().is_some_and(|e| e == "zst"))
        {
            if self.stamp.is_some_and(|(_, len)| stamp.1 <= len) {
                self.offset = 0;
                self.turn = Turn::default();
                self.pending_frame.clear();
            }
            let _ = crate::dsh_log::read_appended(
                file,
                &mut self.offset,
                &mut self.pending_frame,
                |v| self.turn.record(source, v),
            );
        } else if source == "gemini-cli" && path.extension().is_some_and(|e| e == "json") {
            if meta.len() > MAX_CHUNK * 8 {
                return None;
            }
            let snapshot: Value = serde_json::from_reader(file.take(MAX_CHUNK * 8)).ok()?;
            self.turn = Turn {
                id: snapshot["sessionId"].as_str().map(String::from),
                ..Default::default()
            };
            for v in snapshot["messages"].as_array()? {
                self.turn.record(source, v);
            }
        } else {
            if self.stamp.is_some_and(|(_, len)| stamp.1 <= len) {
                self.offset = 0;
                self.turn = Turn::default();
                self.skip_line = false;
            }
            if stamp.1.saturating_sub(self.offset) > MAX_CHUNK {
                self.offset = stamp.1 - MAX_CHUNK;
                self.turn = Turn::default();
                self.skip_line = true;
            }
            file.seek(SeekFrom::Start(self.offset)).ok()?;
            let mut bytes = Vec::new();
            file.take(MAX_CHUNK).read_to_end(&mut bytes).ok()?;
            for line in bytes.split_inclusive(|&c| c == b'\n') {
                if line.last() != Some(&b'\n') {
                    break;
                }
                self.offset += line.len() as u64;
                if std::mem::take(&mut self.skip_line) {
                    continue;
                }
                if let Ok(value) = serde_json::from_slice::<Value>(line) {
                    if source == "dsh" {
                        crate::dsh_log::visit_record(&value, &mut |v| self.turn.record(source, v));
                    } else {
                        self.turn.record(source, &value);
                    }
                }
            }
        }
        if source == "claude-code" {
            let raw = self.turn.id.as_deref().map(crate::native_export::claude_raw_session_id).unwrap_or("");
            self.turn.id = Some(crate::harnesses::claude_identity(path, raw, self.turn.claude_sidechain, None).0);
        }
        if source == "antigravity" {
            let id = path.ancestors().nth(3)?.file_name()?.to_str()?.to_owned();
            self.turn.id = Some(id);
        }
        self.stamp = Some(stamp);
        Some(())
    }
}

fn overlap_ms(a_start: i64, a_end: i64, b_start: i64, b_end: i64) -> i64 {
    let start = a_start.max(b_start);
    let end = a_end.min(b_end);
    (end - start).max(0)
}

fn avg_speed_from<'a>(iter: impl Iterator<Item = &'a TimedResponse>, limit: usize) -> Option<f64> {
    // Only 3 or 10 samples contribute. Keep a stable shortlist instead of sorting
    // the entire 30-minute history on every active tick.
    let mut rows: Vec<&TimedResponse> = Vec::with_capacity(limit);
    for row in iter {
        let pos = rows.partition_point(|prev| prev.end_ms >= row.end_ms);
        if pos < limit {
            if rows.len() == limit {
                rows.pop();
            }
            rows.insert(pos, row);
        }
    }
    let out: u128 = rows.iter().map(|r| u128::from(r.output_tokens)).sum();
    let ms: u128 = rows.iter().map(|r| r.duration_ms() as u128).sum();
    (out > 0 && ms > 0).then(|| out as f64 * 1000.0 / ms as f64)
}

/// Evaluate Agent Speed's exact 3-second rolling window + in-flight estimation + multi-agent sum.
fn evaluate_live_snapshot(agents: &[(&str, &Turn)], now: i64) -> Option<LiveSpeedState> {
    let win_start = now - WINDOW_MS;
    let win_sec = WINDOW_MS as f64 / 1000.0;

    // Keep history for estimates, but skip the global hash set and per-agent allocations
    // if no phase or response can contribute to the current window.
    if !agents.iter().any(|(_, t)| {
        t.active_phase(now)
            || t.responses.iter().any(|r| r.end_ms > win_start && r.end_ms <= now + 2_000)
    }) {
        return None;
    }

    // 1. Collect globally deduped responses (newest-owning file wins deterministically).
    let mut seen_keys = HashSet::<&str>::new();
    let mut agent_owned: Vec<Vec<&TimedResponse>> = vec![Vec::new(); agents.len()];
    for (idx, (_, turn)) in agents.iter().enumerate() {
        for r in &turn.responses {
            if r.end_ms <= now + 2_000 && r.end_ms >= now - RETENTION_MS && seen_keys.insert(r.key.as_str()) {
                agent_owned[idx].push(r);
            }
        }
    }

    let estimate_speed = |idx: usize, source: &str, model: Option<&str>| -> Option<f64> {
        // 1) Up to 3 newest measured responses of this agent in the last 10 minutes.
        if let Some(s) = avg_speed_from(
            agent_owned[idx]
                .iter()
                .copied()
                .filter(|r| r.end_ms >= now - AGENT_RECENT_MS),
            3,
        ) {
            return Some(s);
        }
        // 2) Up to 10 newest measured responses of the same model in the last 30 minutes.
        if let Some(m) = model {
            if let Some(s) = avg_speed_from(
                agent_owned
                    .iter()
                    .flat_map(|v| v.iter().copied())
                    .filter(|r| r.model.as_deref() == Some(m) && r.end_ms >= now - RETENTION_MS),
                10,
            ) {
                return Some(s);
            }
        }
        // 3) Up to 10 newest measured responses of the same source in the last 30 minutes.
        avg_speed_from(
            agents
                .iter()
                .enumerate()
                .filter(|(_, (src, _))| *src == source)
                .flat_map(|(i, _)| agent_owned[i].iter().copied())
                .filter(|r| r.end_ms >= now - RETENTION_MS),
            10,
        )
    };

    let mut total_measured = 0.0f64;
    let mut total_estimated = 0.0f64;
    let mut generating_count = 0usize;
    let mut tool_count = 0usize;
    let mut agent_rates: BTreeMap<String, f64> = BTreeMap::new();

    // Choose primary agent to display in hero card (highest active rate, then latest activity).
    let mut primary: Option<(f64, i64, usize, Option<String>)> = None;

    for (idx, (source, turn)) in agents.iter().enumerate() {
        let mut a_measured = 0.0f64;
        let mut latest_end_ms = 0i64;
        for r in &agent_owned[idx] {
            latest_end_ms = latest_end_ms.max(r.end_ms);
            let dur = r.duration_ms();
            let ov = overlap_ms(win_start, now, r.end_ms - dur, r.end_ms);
            if ov > 0 {
                a_measured += r.output_tokens as f64 * (ov as f64 / dur as f64);
            }
        }

        let mut a_estimated = 0.0f64;
        let mut tool_name = None;
        let mut is_active_agent = a_measured > 0.0;

        if turn.active_phase(now) {
            match &turn.phase {
                LivePhase::Generating { start_ms, .. } => {
                    generating_count += 1;
                    is_active_agent = true;
                    let est_start = (*start_ms).max(latest_end_ms);
                    let ov = overlap_ms(win_start, now, est_start, now);
                    if ov > 0 {
                        if let Some(est_rate) = estimate_speed(idx, source, turn.model.as_deref()) {
                            a_estimated = est_rate * (ov as f64 / 1000.0);
                        }
                    }
                }
                LivePhase::Tools { tool_name: tn } => {
                    tool_count += 1;
                    is_active_agent = true;
                    tool_name = tn.clone();
                }
                LivePhase::Idle => {}
            }
        }

        total_measured += a_measured;
        total_estimated += a_estimated;

        let a_rate = (a_measured + a_estimated) / win_sec;
        if a_rate >= 0.05 {
            if let Some(sid) = &turn.id {
                let rounded = (a_rate * 10.0).round() / 10.0;
                agent_rates.insert(format!("{source}:{sid}"), rounded);
            }
        }
        if is_active_agent {
            let candidate = (a_rate, turn.last_line_ms, idx, tool_name);
            let replace = match &primary {
                None => true,
                Some((best_rate, best_ms, _, _)) => {
                    candidate.0 > *best_rate + 0.05
                        || ((candidate.0 - *best_rate).abs() <= 0.05 && candidate.1 > *best_ms)
                }
            };
            if replace {
                primary = Some(candidate);
            }
        }
    }

    let total_tokens = total_measured + total_estimated;
    if total_tokens < 0.01 && generating_count == 0 && tool_count == 0 {
        return None;
    }

    let (_, _, p_idx, p_tool) = primary?;
    let (p_source, p_turn) = agents[p_idx];
    let raw_rate = total_tokens / win_sec;
    let (output_tok_per_sec, speed_provenance, note) = if total_tokens >= 0.01 {
        let rate = (raw_rate * 10.0).round() / 10.0;
        if total_measured >= total_estimated && total_measured > 0.0 {
            (
                Some(rate),
                MetricProvenance::Measured,
                "3s 实时滑动窗口 · 本地实测输出速度",
            )
        } else {
            (
                Some(rate),
                MetricProvenance::Estimated,
                "3s 实时滑动窗口 · 本回合进行中估算",
            )
        }
    } else if generating_count > 0 {
        (
            None,
            MetricProvenance::Unavailable,
            "等待首个可计算速率的输出记录",
        )
    } else {
        (None, MetricProvenance::Unavailable, "等待工具执行返回")
    };

    Some(LiveSpeedState {
        active: true,
        provider: p_source.to_string(),
        session_id: p_turn.id.clone(),
        session_title: p_turn.title.clone(),
        model: p_turn.model.clone(),
        output_tok_per_sec,
        speed_provenance,
        ttft_ms: p_turn.last_ttft_ms,
        ttft_provenance: if p_turn.last_ttft_ms.is_some() {
            MetricProvenance::Measured
        } else {
            MetricProvenance::Unavailable
        },
        active_tool: p_tool,
        generating_count,
        tool_count,
        agent_rates,
        sse_connected: false,
        sse_url: String::new(),
        updated_at_ms: now,
        note: note.into(),
    })
}

pub fn spawn(
    stop: Arc<AtomicBool>,
    homes: HashMap<String, String>,
    publish: impl Fn(LiveSpeedState) + Send + 'static,
) {
    std::thread::spawn(move || {
        monitor(
            &stop,
            |id| {
                homes
                    .get(id)
                    .map(PathBuf::from)
                    .unwrap_or_else(|| default_home_for(id))
            },
            publish,
        )
    });
}

fn discover_antigravity_dbs(home: &Path) -> Vec<PathBuf> {
    let dir = home.join("conversations");
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension().is_some_and(|e| e == "db")
                && p.file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.len() == 36 && s.contains('-'))
        })
        .collect()
}

fn recently_written_with_wal(path: &Path) -> bool {
    if recently_written(path) {
        return true;
    }
    if path.extension().is_some_and(|e| e == "db") {
        let wal = path.with_extension("db-wal");
        if recently_written(&wal) {
            return true;
        }
    }
    false
}

fn monitor(
    stop: &AtomicBool,
    home_for: impl Fn(&str) -> PathBuf,
    publish: impl Fn(LiveSpeedState),
) {
    let mut files: HashMap<LivePath, Cursor> = HashMap::new();
    let mut watch_roots: Vec<WatchRoot> = Vec::new();
    for source in SOURCES {
        let home = home_for(source);
        let root = match source {
            "codex" | "dsh" => home.join("sessions"),
            "antigravity" => home.join("brain"),
            "claude-code" => home.join("projects"),
            _ => home.clone(),
        };
        watch_roots.push((source, home.clone(), root));
        if source == "antigravity" {
            watch_roots.push(("antigravity", home.clone(), home.join("conversations")));
        }
    }
    let opencode_home = home_for("opencode");
    let db = opencode_home.join("opencode.db");
    let wal = db.with_extension("db-wal");

    let (tx, rx) = std::sync::mpsc::sync_channel(2048);
    let overflow = Arc::new(AtomicBool::new(false));
    let reset = overflow.clone();
    let roots = watch_roots.clone();
    let watched_db = db.clone();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event {
            if event.need_rescan() {
                reset.store(true, Ordering::Relaxed);
            }
            if matches!(
                event.kind,
                notify::EventKind::Create(_) | notify::EventKind::Modify(_)
            ) {
                for path in event.paths {
                    route_live_change(&roots, &watched_db, path, |change| {
                        if tx.try_send(change).is_err() {
                            reset.store(true, Ordering::Relaxed);
                        }
                    });
                }
            }
        } else {
            reset.store(true, Ordering::Relaxed);
        }
    })
    .ok();

    let mut watched_dirs: HashSet<PathBuf> = HashSet::new();
    let mut last_pruned = Instant::now();
    let mut last_poll = Instant::now();
    let mut scanned = None;
    let mut opencode = OpenCodeCursor::default();
    let mut shown: Option<LiveSpeedState> = None;
    let mut last_emit = Instant::now();

    while !stop.load(Ordering::SeqCst) {
        let overflowed = overflow.swap(false, Ordering::Relaxed);
        let rescan = scanned.is_none_or(|at: Instant| at.elapsed() >= Duration::from_secs(10)) || overflowed;
        if rescan {
            let recover = scanned.is_none() || overflowed;
            for (source, home, root) in &watch_roots {
                if !root.is_dir() {
                    watched_dirs.remove(root);
                    continue;
                }
                if !watched_dirs.contains(root) || recover {
                    if !watched_dirs.contains(root)
                        && watcher
                            .as_mut()
                            .is_some_and(|w| w.watch(root, RecursiveMode::Recursive).is_ok())
                    {
                        watched_dirs.insert(root.clone());
                    }
                    if *source == "antigravity" && root.file_name().is_some_and(|n| n == "conversations") {
                        for path in discover_antigravity_dbs(home) {
                            if recently_written_with_wal(&path) {
                                files.entry(("antigravity", path)).or_default().dirty |= overflowed;
                            }
                        }
                    } else {
                        for path in history_paths(source, home) {
                            if path.starts_with(root) && recently_written(&path) {
                                files.entry((*source, path)).or_default();
                            }
                        }
                    }
                }
            }
            if opencode_home.is_dir() && !watched_dirs.contains(&opencode_home) {
                if watcher
                    .as_mut()
                    .is_some_and(|w| w.watch(&opencode_home, RecursiveMode::NonRecursive).is_ok())
                {
                    watched_dirs.insert(opencode_home.clone());
                }
            }
            scanned = Some(Instant::now());
        }

        // Process any queued FS notifications immediately.
        for change in rx.try_iter().take(2048) {
            ingest_watch_path(&mut files, &mut opencode, change);
        }

        let prune = last_pruned.elapsed() >= Duration::from_secs(60);
        if prune {
            files.retain(|(_, p), _| recently_written_with_wal(p));
            last_pruned = Instant::now();
        }

        let now = now_ms();
        // Watch events drive immediate reads. The periodic sweep also covers missed
        // events and open SQLite WALs whose visible mtime can lag behind writes.
        let poll = rescan || last_poll.elapsed() >= FILE_POLL;
        if poll {
            last_poll = Instant::now();
        }
        opencode.dirty |= overflowed;
        opencode.refresh(&db, &wal, now, poll);
        let mut wait = FILE_POLL;
        if opencode.dirty {
            wait = pending_wait(opencode.last_read, OPENCODE_READ_INTERVAL);
        }

        // Avoid double-counting an Antigravity transcript if its DB is already tracked.
        let mut agy_db_ids = HashSet::new();
        for ((source, path), cursor) in &mut files {
            let initial = cursor.stamp.is_none();
            let read = cursor.refresh(source, path, now, poll).is_some();
            if prune || (initial && read) {
                cursor.turn.prune(now);
            }
            if cursor.dirty {
                wait = wait.min(pending_wait(cursor.last_db_read, AGY_READ_INTERVAL));
            }
        }
        for ((source, path), cursor) in &files {
            if *source == "antigravity" && path.extension().is_some_and(|e| e == "db") {
                if let Some(id) = cursor.turn.id.as_deref() {
                    agy_db_ids.insert(id);
                }
            }
        }

        let mut active_agents = Vec::with_capacity(files.len() + opencode.turns.len());
        for ((source, path), cursor) in &files {
            if *source == "antigravity" && !path.extension().is_some_and(|e| e == "db") {
                if cursor.turn.id.as_deref().is_some_and(|id| agy_db_ids.contains(id)) {
                    continue;
                }
            }
            active_agents.push((*source, &cursor.turn));
        }
        for t in &opencode.turns {
            active_agents.push(("opencode", t));
        }

        let newest = evaluate_live_snapshot(&active_agents, now);

        let changed = match (&newest, &shown) {
            (None, None) => false,
            (Some(_), None) | (None, Some(_)) => true,
            (Some(a), Some(b)) => {
                a.provider != b.provider
                    || a.session_id != b.session_id
                    || a.output_tok_per_sec != b.output_tok_per_sec
                    || a.speed_provenance != b.speed_provenance
                    || a.active_tool != b.active_tool
                    || a.generating_count != b.generating_count
                    || a.tool_count != b.tool_count
                    || a.agent_rates != b.agent_rates
                    || last_emit.elapsed() >= Duration::from_secs(1)
            }
        };

        if changed {
            let next = newest.clone().unwrap_or_else(|| LiveSpeedState {
                provider: shown
                    .as_ref()
                    .map(|s| s.provider.clone())
                    .unwrap_or_default(),
                note: "等待本地会话活动".into(),
                ..Default::default()
            });
            last_emit = Instant::now();
            publish(next);
            shown = newest;
        }

        // Keep a trailing read scheduled even if the display is still idle.
        if shown.is_some() {
            wait = wait.min(ACTIVE_TICK);
        }
        wait = wait.min(FILE_POLL.saturating_sub(last_poll.elapsed()));
        if let Ok(first) = rx.recv_timeout(wait) {
            ingest_watch_path(&mut files, &mut opencode, first);
        }
    }
}

// SQLite readers can update the shared-memory index themselves. Only the
// database and its WAL contain new rows. Filter before waking the monitor.
fn live_change_path(path: PathBuf) -> Option<PathBuf> {
    match path.extension().and_then(|ext| ext.to_str()) {
        Some("db-shm") => None,
        Some("db-wal") => Some(path.with_extension("db")),
        _ => Some(path),
    }
}

type LivePath = (&'static str, PathBuf);
type WatchRoot = (&'static str, PathBuf, PathBuf);
type DbStamp = (Option<(SystemTime, u64)>, Option<(SystemTime, u64)>);

fn route_live_change(
    watch_roots: &[WatchRoot],
    db: &Path,
    path: PathBuf,
    mut send: impl FnMut(LivePath),
) {
    let Some(path) = live_change_path(path) else { return };
    if path == db {
        send(("opencode", path));
        return;
    }
    for (source, _, root) in watch_roots {
        if path.starts_with(root) && accepts_path(source, &path) {
            send((*source, path.clone()));
        }
    }
}

fn ingest_watch_path(
    files: &mut HashMap<LivePath, Cursor>,
    opencode: &mut OpenCodeCursor,
    change: LivePath,
) {
    if change.0 == "opencode" {
        opencode.dirty = true;
    } else {
        files.entry(change).or_default().dirty = true;
    }
}

fn pending_wait(last: Option<Instant>, interval: Duration) -> Duration {
    last.map_or(Duration::ZERO, |at| interval.saturating_sub(at.elapsed()))
}

#[derive(Default)]
struct OpenCodeCursor {
    stamp: DbStamp,
    dirty: bool,
    last_read: Option<Instant>,
    turns: Vec<Turn>,
}

impl OpenCodeCursor {
    fn refresh(&mut self, db: &Path, wal: &Path, now: i64, poll: bool) {
        if (!poll && !self.dirty)
            || self.last_read.is_some_and(|t| t.elapsed() < OPENCODE_READ_INTERVAL)
        {
            return;
        }
        let stamp = |p: &Path| {
            fs::metadata(p)
                .ok()
                .and_then(|m| Some((m.modified().ok()?, m.len())))
        };
        let current = (stamp(db), stamp(wal));
        if !self.dirty && self.stamp == current && !self.turns.iter().any(|t| t.active_phase(now)) {
            return;
        }
        self.dirty = false;
        self.last_read = Some(Instant::now());
        self.turns = read_opencode_live_turns(db, now);
        self.stamp = current;
    }
}

fn read_opencode_live_turns(db: &Path, now: i64) -> Vec<Turn> {
    let Ok(snap) = crate::harnesses::open_sqlite_readonly_snapshot(db) else {
        return Vec::new();
    };
    let Ok(mut stmt) = snap.conn.prepare(
        "SELECT m.session_id, m.data, s.title, m.id FROM session s
         JOIN message m ON m.session_id = s.id WHERE s.time_updated >= ?1 AND m.time_created >= ?2
         ORDER BY m.time_created DESC LIMIT 32",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([now - RETENTION_MS, now - RETENTION_MS], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, String>(3)?,
        ))
    }) else {
        return Vec::new();
    };

    let mut by_session: HashMap<String, Turn> = HashMap::new();
    for (sid, raw, title, message_id) in rows.flatten() {
        let Ok(v) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if v["role"] != "assistant" {
            continue;
        }
        let Some(start) = v.pointer("/time/created").and_then(Value::as_i64) else {
            continue;
        };
        let turn = by_session.entry(sid.clone()).or_insert_with(|| Turn {
            id: Some(sid.clone()),
            title: title.clone(),
            ..Default::default()
        });
        if let Some(m) = v["modelID"].as_str() {
            if turn.model.is_none() {
                turn.model = Some(m.to_owned());
            }
        }
        if let Some(end) = v.pointer("/time/completed").and_then(Value::as_i64) {
            let out_tok = v.pointer("/tokens/output").and_then(Value::as_u64).unwrap_or(0)
                + v.pointer("/tokens/reasoning").and_then(Value::as_u64).unwrap_or(0);
            turn.last_line_ms = turn.last_line_ms.max(end);
            if out_tok > 0 && end >= start && end - start <= MAX_RESPONSE_DURATION_MS {
                turn.upsert_response(TimedResponse {
                    key: format!("opencode:{message_id}"),
                    model: v["modelID"].as_str().map(str::to_owned),
                    start_ms: end - (end - start).max(MIN_RESPONSE_DURATION_MS),
                    end_ms: end,
                    output_tokens: out_tok,
                    ttft_ms: None,
                });
            }
        } else {
            let active_tool: Option<(String, i64)> = snap
                .conn
                .query_row(
                    "SELECT COALESCE(json_extract(data, '$.tool'), ''), COALESCE(time_updated, 0)
                     FROM part WHERE message_id=?1 AND json_extract(data,'$.type')='tool'
                     AND json_extract(data,'$.state.status') IN ('pending','running')
                     ORDER BY time_updated DESC LIMIT 1",
                    [&message_id],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
                )
                .ok();
            if let Some((tool_name, t_at)) = active_tool.filter(|(_, t)| *t > 0 && now.saturating_sub(*t) <= PHASE_STALE_MS) {
                turn.last_line_ms = turn.last_line_ms.max(t_at);
                turn.phase = LivePhase::Tools {
                    tool_name: (!tool_name.is_empty()).then_some(tool_name),
                };
                continue;
            }
            let (chars, at): (i64, i64) = snap
                .conn
                .query_row(
                    "SELECT COALESCE(SUM(length(json_extract(data, '$.text'))),0),
                     COALESCE(MAX(time_updated),0) FROM part WHERE message_id=?1 AND json_extract(data,'$.type') IN ('text','reasoning')",
                    [&message_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap_or_default();
            if at > 0 && now.saturating_sub(at) <= PHASE_STALE_MS {
                turn.last_line_ms = turn.last_line_ms.max(at);
                turn.phase = LivePhase::Generating { start_ms: start, activity_ms: at };
                if chars > 0 && at > start && now.saturating_sub(at) <= 4_000 {
                    let est_tokens = (chars as u64 / 4).max(1);
                    turn.upsert_response(TimedResponse {
                        key: format!("opencode-live:{message_id}"),
                        model: v["modelID"].as_str().map(str::to_owned),
                        start_ms: at - (at - start).max(MIN_RESPONSE_DURATION_MS),
                        end_ms: at,
                        output_tokens: est_tokens,
                        ttft_ms: None,
                    });
                }
            }
        }
    }
    by_session.into_values().collect()
}

fn accepts_path(source: &str, p: &Path) -> bool {
    let filename = p.file_name().and_then(|f| f.to_str());
    match source {
        "dsh" => matches!(filename, Some("session.v4.jsonl" | "session.v4.jsonl.zstd")),
        "antigravity" => {
            (p.extension().is_some_and(|e| e == "db")
                && p.parent().and_then(Path::file_name).is_some_and(|d| d == "conversations")
                && p.file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.len() == 36 && s.contains('-')))
                || p.ends_with(".system_generated/logs/transcript.jsonl")
                || (p.ends_with(".system_generated/logs/transcript_full.jsonl")
                    && !p.with_file_name("transcript.jsonl").is_file())
        }
        "gemini-cli" => {
            p.parent()
                .and_then(Path::file_name)
                .is_some_and(|d| d == "chats")
                && p.extension().is_some_and(|e| e == "json" || e == "jsonl")
        }
        "codex" => crate::codex_log::accepts(p),
        _ => p.extension().is_some_and(|e| e == "jsonl"),
    }
}

fn recently_written(path: &Path) -> bool {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < Duration::from_secs(1800))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    #[test]
    fn watcher_filters_unrelated_activity_before_waking_the_monitor() {
        let roots: Vec<WatchRoot> = vec![
            ("gemini-cli", "g".into(), "g".into()),
            ("antigravity", "g/ag".into(), "g/ag/conversations".into()),
            ("codex", "c".into(), "c/sessions".into()),
            ("dsh", "d".into(), "d/sessions".into()),
            ("claude-code", "a".into(), "a/projects".into()),
        ];
        let db = Path::new("o/opencode.db");
        let mut changes = vec![];
        for raw in [
            "g/settings.json",
            "g/ag/brain/project/task.md",
            "g/ag/conversations/00000000-0000-0000-0000-000000000001.db-shm",
            "o/opencode.db-shm",
            "o/another.db-wal",
            "c/archive/not-watched.jsonl",
            "g/tmp/project/chats/session.json",
            "g/ag/conversations/00000000-0000-0000-0000-000000000001.db-wal",
            "o/opencode.db-wal",
            "c/sessions/rollout.jsonl.zst",
            "d/sessions/session.v4.jsonl.zstd",
            "a/projects/agent.jsonl",
        ] {
            route_live_change(&roots, db, raw.into(), |change| changes.push(change));
        }
        let sources: Vec<_> = changes.iter().map(|(source, _)| *source).collect();
        assert_eq!(sources, ["gemini-cli", "antigravity", "opencode", "codex", "dsh", "claude-code"]);
        assert_eq!(changes[1].1.extension().unwrap(), "db");
        assert_eq!(changes[2].1, db);
    }

    #[test]
    fn database_read_throttle_preserves_trailing_events() {
        let mut oc = OpenCodeCursor {
            dirty: true,
            last_read: Some(Instant::now()),
            ..Default::default()
        };
        let mut ag = Cursor {
            dirty: true,
            last_db_read: Some(Instant::now()),
            ..Default::default()
        };
        let db = Path::new("watch-test.db");
        let wal = db.with_extension("db-wal");
        oc.refresh(db, &wal, 12_000, false);
        assert!(oc.dirty);
        assert!(ag.refresh("antigravity", db, 12_000, false).is_none());
        assert!(ag.dirty);
        assert!(pending_wait(oc.last_read, OPENCODE_READ_INTERVAL) < FILE_POLL);
        assert!(pending_wait(ag.last_db_read, AGY_READ_INTERVAL) < FILE_POLL);
    }

    #[test]
    fn claude_dedup_expires_and_speed_samples_preserve_tie_order() {
        let mut t = Turn::default();
        for (idx, at) in [500, 2_000, 3_000, 2_000, 1_000, 4_000].into_iter().enumerate() {
            t.record("claude-code", &json!({"type":"user", "time":at-500}));
            t.record("claude-code", &json!({"type":"assistant","time":at,
                "message":{"id":idx.to_string(),"stop_reason":"end_turn","usage":{"output_tokens":idx + 1}}}));
        }
        // Keep the first 2_000ms sample when only one of the tied rows fits.
        assert_eq!(avg_speed_from(t.responses.iter(), 3), Some(11.0 / 1.5));
        t.prune(RETENTION_MS + 3_000);
        assert_eq!(t.claude_seen.len(), 2);
        assert_eq!(t.response_pos.len(), 2);
        assert_eq!(t.responses.len(), 2);
    }

    #[test]
    fn sqlite_live_notifications_skip_reader_activity_but_keep_wal_commits() {
        for db in [
            PathBuf::from("opencode/opencode.db"),
            PathBuf::from("conversations/00000000-0000-0000-0000-000000000001.db"),
        ] {
            assert_eq!(live_change_path(db.with_extension("db-shm")), None);
            assert_eq!(live_change_path(db.with_extension("db-wal")), Some(db.clone()));
            assert_eq!(live_change_path(db.clone()), Some(db));
        }
        let log = PathBuf::from("sessions/rollout.jsonl");
        assert_eq!(live_change_path(log.clone()), Some(log));
    }

    #[test]
    fn codex_multistep_and_window_estimates_smoothly() {
        let mut t = Turn::default();
        let record = |t: &mut Turn, time, kind, payload| {
            t.record("codex", &json!({"time": time, "type": kind, "payload": payload}))
        };
        record(&mut t, 10_000, "event_msg", json!({"type": "task_started"}));
        record(&mut t, 10_250, "response_item", json!({"type": "reasoning"}));
        record(
            &mut t,
            12_000,
            "token_usage_record",
            json!({"response_id": "r1", "usage": {"output_tokens": 120}}),
        );
        // Right at 12_000: 120 tokens across 2s inside 3s window -> 120 / 3 = 40.0 tok/s (measured)
        let s1 = evaluate_live_snapshot(&[("codex", &t)], 12_000).unwrap();
        assert_eq!(s1.output_tok_per_sec, Some(40.0));
        assert_eq!(s1.speed_provenance, MetricProvenance::Measured);
        assert_eq!(s1.ttft_ms, Some(250));
        assert_eq!(s1.tool_count, 1);

        // Next tool output starts step 2 at 16_000 (outside step 1's 3s window) -> in-flight estimation kicks in!
        record(&mut t, 16_000, "response_item", json!({"type": "function_call_output"}));
        let s2 = evaluate_live_snapshot(&[("codex", &t)], 19_000).unwrap();
        // Agent recent speed = 120 / 2s = 60.0 tok/s; full 3s in-flight overlap -> 60.0 tok/s (estimated)
        assert_eq!(s2.output_tok_per_sec, Some(60.0));
        assert_eq!(s2.speed_provenance, MetricProvenance::Estimated);
        assert_eq!(s2.generating_count, 1);

        // Missing finish event: expire even though the previous response is
        // still available for estimating the next step.
        record(&mut t, 23_000, "turn_context", json!({}));
        assert!(evaluate_live_snapshot(&[("codex", &t)], 16_000 + GENERATION_SILENCE_MS).is_none());
        record(&mut t, 25_000, "response_item", json!({"type": "reasoning"}));
        assert!(evaluate_live_snapshot(&[("codex", &t)], 25_100).is_some());

        // Task complete clears active phase; decays cleanly to idle after 3s window passes
        record(&mut t, 26_000, "event_msg", json!({"type": "task_complete"}));
        assert!(evaluate_live_snapshot(&[("codex", &t)], 26_001).is_none());
    }

    #[test]
    fn multi_agent_window_sums_concurrent_throughput() {
        let mut a = Turn { id: Some("s1".into()), ..Default::default() };
        let mut b = Turn { id: Some("s2".into()), ..Default::default() };
        a.record("dsh", &json!({"type": "step/start", "time": 10_000}));
        a.record("dsh", &json!({"type": "assistant/message", "time": 13_000, "data": {"usage": {"outputTokens": 90}}}));
        b.record("claude-code", &json!({"type": "user", "time": 10_000}));
        b.record("claude-code", &json!({"type": "assistant", "time": 13_000, "message": {"id": "m1", "stop_reason": "end_turn", "usage": {"output_tokens": 150}}}));
        // Over [10_000, 13_000]: 90/3 + 150/3 = 30 + 50 = 80.0 tok/s!
        let snap = evaluate_live_snapshot(&[("dsh", &a), ("claude-code", &b)], 13_000).unwrap();
        assert_eq!(snap.output_tok_per_sec, Some(80.0));
        assert_eq!(snap.agent_rates.get("dsh:s1"), Some(&30.0));
        assert_eq!(snap.agent_rates.get("claude-code:s2"), Some(&50.0));
    }

    #[test]
    fn local_formats_publish_rates_only_after_timed_output() {
        for (source, start, end) in [
            (
                "antigravity",
                json!({"type":"USER_INPUT"}),
                json!({"type":"PLANNER_RESPONSE","output_tokens":90}),
            ),
            (
                "claude-code",
                json!({"type":"user"}),
                json!({"type":"assistant","message":{"id":"m","stop_reason":"end_turn","usage":{"output_tokens":90}}}),
            ),
            (
                "gemini-cli",
                json!({"type":"user"}),
                json!({"type":"gemini","id":"g1","tokens":{"output":90}}),
            ),
            (
                "dsh",
                json!({"type":"step/start"}),
                json!({"type":"assistant/message","data":{"usage":{"outputTokens":90}}}),
            ),
        ] {
            let mut t = Turn::default();
            let (mut start, mut end) = (start, end);
            start["time"] = json!(10_000);
            end["time"] = json!(13_000);
            t.record(source, &start);
            assert_eq!(
                evaluate_live_snapshot(&[(source, &t)], 11_000).unwrap().output_tok_per_sec,
                None
            );
            t.record(source, &end);
            assert_eq!(
                evaluate_live_snapshot(&[(source, &t)], 13_000).unwrap().output_tok_per_sec,
                Some(30.0),
                "{source}"
            );
        }
    }

    #[test]
    fn claude_subagent_live_keys_match_the_catalog_after_appends() {
        let path = std::env::temp_dir().join(format!("prism-live-agent-{}.jsonl", std::process::id()));
        fs::write(&path, b"{\"sessionId\":\"main\",\"isSidechain\":true}\n").unwrap();
        let mut cursor = Cursor::default();
        cursor.refresh("claude-code", &path, 10_000, true).unwrap();
        let expected = format!("main::subagent::{}", path.file_stem().unwrap().to_string_lossy());
        assert_eq!(cursor.turn.id.as_deref(), Some(expected.as_str()));
        File::options().append(true).open(&path).unwrap().write_all(b"{\"type\":\"summary\"}\n").unwrap();
        cursor.refresh("claude-code", &path, 11_000, true).unwrap();
        assert_eq!(cursor.turn.id.as_deref(), Some(expected.as_str()));
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn jsonl_cursor_retries_partial_record_on_append() {
        let path =
            std::env::temp_dir().join(format!("prism-live-partial-{}.jsonl", std::process::id()));
        fs::write(
            &path,
            b"{\"type\":\"step/start\",\"time\":10000}\n{\"type\":\"event\",\"event\":",
        )
        .unwrap();
        let mut cursor = Cursor::default();
        cursor.refresh("dsh", &path, 10_500, true).unwrap();
        assert_eq!(cursor.turn.start, Some(10_000));
        File::options()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{\"type\":\"assistant/message\",\"time\":13000,\"data\":{\"usage\":{\"outputTokens\":90}}}}\n")
            .unwrap();
        // An unrelated write must not read this file. A matching notification
        // should observe the append immediately, before the fallback sweep.
        assert!(cursor.refresh("dsh", &path, 13_000, false).is_none());
        assert!(cursor.turn.responses.is_empty());
        cursor.dirty = true;
        cursor.refresh("dsh", &path, 13_000, false).unwrap();
        assert_eq!(
            evaluate_live_snapshot(&[("dsh", &cursor.turn)], 13_000)
                .unwrap()
                .output_tok_per_sec,
            Some(30.0)
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn sqlite_completion_respects_timing_and_idle_cutoff() {
        let path =
            std::env::temp_dir().join(format!("prism-live-db-{}.sqlite", std::process::id()));
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE session(id TEXT,title TEXT,time_updated INTEGER);
             CREATE TABLE message(session_id TEXT,time_created INTEGER,data TEXT,id TEXT);
             INSERT INTO session VALUES ('s','test',13000);
             INSERT INTO message VALUES ('s',10000,'{\"role\":\"assistant\",\"time\":{\"created\":10000,\"completed\":13000},\"tokens\":{\"output\":90}}','m');",
        )
        .unwrap();
        let mut cursor = OpenCodeCursor::default();
        let wal = path.with_extension("sqlite-wal");
        cursor.refresh(&path, &wal, 13_000, false);
        assert!(cursor.last_read.is_none());
        cursor.refresh(&path, &wal, 13_000, true);
        let refs: Vec<(&str, &Turn)> = cursor.turns.iter().map(|t| ("opencode", t)).collect();
        assert_eq!(
            evaluate_live_snapshot(&refs, 13_000).unwrap().output_tok_per_sec,
            Some(30.0)
        );
        assert!(evaluate_live_snapshot(&refs, 17_000).is_none());
        cursor.last_read = None;
        cursor.refresh(&path, &wal, 17_000, true);
        assert!(cursor.last_read.is_none(), "idle sweep must not reopen an unchanged DB");
        cursor.dirty = true;
        cursor.refresh(&path, &wal, 17_000, false);
        assert!(cursor.last_read.is_some(), "same-stamp writes must still be read");
        assert!(!cursor.dirty);
        drop(conn);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn watcher_delivers_new_files_then_expires_the_last_sample() {
        use std::sync::mpsc;
        let root = std::env::temp_dir().join(format!("prism-watch-test-{}", std::process::id()));
        let sessions = root.join("dsh/sessions/project/session");
        fs::create_dir_all(&sessions).unwrap();
        let dir = root.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            monitor(
                &flag,
                |s| dir.join(s),
                |sample| {
                    let _ = tx.send(sample);
                },
            )
        });
        let now = now_ms();
        let payload = format!(
            "{}\n{}\n",
            json!({"type":"step/start","time":now-3000}),
            json!({"type":"assistant/message","time":now,"data":{"usage":{"outputTokens":90}}})
        );
        fs::write(sessions.join("session.v4.jsonl"), payload).unwrap();
        let active = rx.recv_timeout(Duration::from_secs(8)).unwrap();
        assert_eq!(active.provider, "dsh");
        assert!(active.output_tok_per_sec.unwrap_or(0.0) > 10.0);
        let deadline = Instant::now() + Duration::from_secs(7);
        while rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
            .active
        {}
        stop.store(true, Ordering::SeqCst);
        thread.join().unwrap();
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn all_six_harnesses_accumulate_rates_and_support_gemini_jsonl_patches() {
        let now = 1_796_315_300_000i64;
        // 1) Codex (modern item_completed + token_usage_record -> 60 tok/s)
        let mut codex = Turn {
            id: Some("c1".into()),
            ..Default::default()
        };
        codex.record("codex", &json!({"time": now - 3_000, "type": "event_msg", "payload": {"type": "task_started"}}));
        codex.record("codex", &json!({"time": now - 2_500, "type": "event_msg", "payload": {"type": "item_completed", "started_at_ms": now - 3_000}}));
        codex.record("codex", &json!({"time": now - 200, "type": "response_item", "payload": {"type": "function_call", "name": "shell"}}));
        codex.record("codex", &json!({"time": now, "type": "token_usage_record", "payload": {"response_id": "cr1", "usage": {"output_tokens": 180}}}));
        assert!(matches!(codex.phase, LivePhase::Tools { ref tool_name } if tool_name.as_deref() == Some("shell")));

        // 2) Gemini CLI JSONL `$set` patch format -> 40 tok/s
        let mut gemini = Turn::default();
        gemini.record("gemini-cli", &json!({"sessionId": "g1"}));
        gemini.record(
            "gemini-cli",
            &json!({
                "$set": {
                    "messages": [
                        {"id": "m1", "timestamp": chrono::DateTime::from_timestamp_millis(now - 3_000).unwrap().to_rfc3339(), "type": "user"},
                        {"id": "m2", "timestamp": chrono::DateTime::from_timestamp_millis(now).unwrap().to_rfc3339(), "type": "gemini", "model": "gemini-3", "tokens": {"output": 90, "thoughts": 30}}
                    ]
                }
            }),
        );

        // 3) Claude Code -> 50 tok/s
        let mut claude = Turn {
            id: Some("cl1".into()),
            ..Default::default()
        };
        claude.record("claude-code", &json!({"time": now - 3_000, "type": "api-request"}));
        claude.record(
            "claude-code",
            &json!({"time": now, "type": "assistant", "message": {"id": "cm1", "model": "claude-sonnet-4", "usage": {"output_tokens": 150}, "stop_reason": "end_turn"}}),
        );

        // 4) DSH -> 30 tok/s
        let mut dsh = Turn {
            id: Some("d1".into()),
            ..Default::default()
        };
        dsh.record("dsh", &json!({"time": now - 3_000, "type": "user/message"}));
        dsh.record("dsh", &json!({"time": now, "type": "assistant/message", "data": {"usage": {"outputTokens": 90}}}));

        // 5) Antigravity -> 80 tok/s
        let mut agy = Turn {
            id: Some("a1".into()),
            ..Default::default()
        };
        agy.record("antigravity", &json!({"time": now - 3_000, "type": "USER_INPUT"}));
        agy.record("antigravity", &json!({"time": now, "type": "PLANNER_RESPONSE", "step_index": 1, "output_tokens": 240}));

        // Sum of all 5 local harnesses: 60 + 40 + 50 + 30 + 80 = 260 tok/s!
        let snap = evaluate_live_snapshot(
            &[
                ("codex", &codex),
                ("gemini-cli", &gemini),
                ("claude-code", &claude),
                ("dsh", &dsh),
                ("antigravity", &agy),
            ],
            now,
        )
        .unwrap();
        assert_eq!(snap.output_tok_per_sec, Some(260.0));
        assert_eq!(snap.agent_rates.get("codex:c1"), Some(&60.0));
        assert_eq!(snap.agent_rates.get("gemini-cli:g1"), Some(&40.0));
        assert_eq!(snap.agent_rates.get("claude-code:cl1"), Some(&50.0));
        assert_eq!(snap.agent_rates.get("dsh:d1"), Some(&30.0));
        assert_eq!(snap.agent_rates.get("antigravity:a1"), Some(&80.0));
    }
}
