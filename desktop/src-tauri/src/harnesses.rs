use chrono::{DateTime, TimeZone, Utc};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::SystemTime,
};
use walkdir::WalkDir;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessCapabilities {
    pub live_speed: bool,
    pub token_usage: bool,
    pub quota: bool,
    pub tool_trace: bool,
    pub preview: bool,
    pub backup_import: bool,
    pub delete_trash: bool,
    pub archive: bool,
    pub repair_recover: bool,
    pub mac_write_gated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessDescriptor {
    pub id: String,
    pub display_name: String,
    pub short_name: String,
    pub category: String,
    pub brand_color: String,
    pub default_home: String,
    pub detected: bool,
    pub source_note: String,
    pub capabilities: HarnessCapabilities,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeSession {
    pub id: String,
    pub title: String,
    pub path: String,
    pub archived: bool,
    pub subagent: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_title: Option<String>,
    pub updated: String,
    pub bytes: u64,
    pub source: String,
    pub compressed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workspace_roots: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeProject {
    pub id: String,
    pub title: String,
    pub path: String,
    pub sessions: Vec<NativeSession>,
    pub can_backup_files: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeCatalog {
    pub provider: String,
    pub home: String,
    pub projects: Vec<NativeProject>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeMessage {
    pub role: String,
    pub time: String,
    pub text: String,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeNavItem {
    pub index: usize,
    pub number: usize,
    pub question: String,
    pub answer: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativePreview {
    pub revision: String,
    pub navigation: Vec<NativeNavItem>,
    pub messages: Vec<NativeMessage>,
    pub total: usize,
    pub next_offset: usize,
    pub has_more: bool,
}

pub struct SqliteSnapshot {
    pub conn: Connection,
}

/// SQLite pins one consistent snapshot on the first read, including committed WAL pages.
pub fn open_sqlite_readonly_snapshot(db_path: &Path) -> Result<SqliteSnapshot, String> {
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|err| format!("{}: {err}", db_path.display()))?;
    conn.busy_timeout(std::time::Duration::from_millis(250))
        .map_err(|err| err.to_string())?;
    conn.execute_batch("PRAGMA query_only = ON; BEGIN DEFERRED;")
        .map_err(|err| err.to_string())?;
    Ok(SqliteSnapshot { conn })
}

pub fn user_home_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

pub fn default_home_for(provider: &str) -> PathBuf {
    let home = user_home_dir();
    match provider {
        "codex" => std::env::var_os("CODEX_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".codex")),
        "claude-code" => std::env::var_os("CLAUDE_CONFIG_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".claude")),
        "opencode" => {
            if let Some(env_path) = std::env::var_os("OPENCODE_DATA_DIR") {
                return PathBuf::from(env_path);
            }
            let xdg = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(||home.join(".local/share")).join("opencode");
            if xdg.exists() {
                return xdg;
            }
            if let Some(data_local) = dirs::data_local_dir() {
                let candidate = data_local.join("opencode");
                if candidate.exists() {
                    return candidate;
                }
            }
            xdg
        }
        "gemini-cli" => std::env::var_os("GEMINI_CLI_HOME")
            .map(PathBuf::from)
            .map(|path| {
                let nested = path.join(".gemini/tmp");
                if nested.is_dir() { nested } else { path }
            })
            .unwrap_or_else(|| home.join(".gemini").join("tmp")),
        "dsh" => std::env::var_os("DSH_MANAGER_HOME").or_else(|| std::env::var_os("DSH_HOME"))
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".dsh")),
        "antigravity" => std::env::var_os("ANTIGRAVITY_MANAGER_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".gemini").join("antigravity")),
        _ => home,
    }
}

pub fn is_valid_provider(provider: &str) -> bool {
    matches!(
        provider,
        "codex" | "claude-code" | "opencode" | "gemini-cli" | "dsh" | "antigravity"
    )
}

pub fn is_legacy_windows_provider(provider: &str) -> bool {
    matches!(provider, "codex" | "dsh" | "antigravity")
}

pub fn discover_harnesses(custom_homes: &HashMap<String, String>) -> Vec<HarnessDescriptor> {
    let is_win = cfg!(windows);
    let specs: [(&str, &str, &str, &str, &str, &str); 6] = [
        (
            "opencode",
            "OpenCode",
            "OpenCode",
            "cli",
            "#10B981",
            "SQLite 历史与官方 SSE 实时文本速度估算、首字延迟",
        ),
        (
            "antigravity",
            "Antigravity",
            "Antigravity",
            "desktop",
            "#6366F1",
            "独立识别桌面版与 agy CLI；从 transcript.jsonl 聚合全部模型响应",
        ),
        (
            "claude-code",
            "Claude Code",
            "Claude",
            "cli",
            "#D97757",
            "JSONL 精确 Token 与工具追踪；支持可选状态栏 5h/7d 额度（允许字段缺失）",
        ),
        (
            "codex",
            "OpenAI Codex",
            "Codex",
            "desktop",
            "#079875",
            "Rollout 精确 Token 统计与本地 rate_limits 订阅额度",
        ),
        (
            "gemini-cli",
            "Gemini CLI",
            "Gemini CLI",
            "cli",
            "#3B82F6",
            "历史读取与搜索；与 Antigravity / agy 严格区分以防重复计费",
        ),
        (
            "dsh",
            "DeepSeek Harness",
            "DSH",
            "desktop",
            "#4F46E5",
            "Workspace v2 / Session v4 归档与项目备份管理",
        ),
    ];

    specs
        .into_iter()
        .map(|(id, display_name, short_name, category, brand_color, source_note)| {
            let home_path = custom_homes
                .get(id)
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| default_home_for(id));
            let detected = home_path.is_dir();
            let win_legacy = is_win && is_legacy_windows_provider(id);
            let capabilities = match id {
                "opencode" => HarnessCapabilities {
                    live_speed: true,
                    token_usage: true,
                    quota: false,
                    tool_trace: true,
                    preview: true,
                    backup_import: true,
                    delete_trash: true,
                    archive: true,
                    repair_recover: false,
                    mac_write_gated: !is_win,
                },
                "claude-code" => HarnessCapabilities {
                    live_speed: true,
                    token_usage: true,
                    quota: true,
                    tool_trace: true,
                    preview: true,
                    backup_import: true,
                    delete_trash: true,
                    archive: true,
                    repair_recover: false,
                    mac_write_gated: !is_win,
                },
                "gemini-cli" => HarnessCapabilities {
                    live_speed: true,
                    token_usage: true,
                    quota: false,
                    tool_trace: true,
                    preview: true,
                    backup_import: true,
                    delete_trash: true,
                    archive: true,
                    repair_recover: false,
                    mac_write_gated: !is_win,
                },
                "codex" => HarnessCapabilities {
                    live_speed: true,
                    token_usage: true,
                    quota: true,
                    tool_trace: true,
                    preview: true,
                    backup_import: win_legacy,
                    delete_trash: win_legacy,
                    archive: true,
                    repair_recover: win_legacy,
                    mac_write_gated: !is_win,
                },
                "antigravity" => HarnessCapabilities {
                    live_speed: true,
                    token_usage: true,
                    quota: false,
                    tool_trace: true,
                    preview: true,
                    backup_import: win_legacy,
                    delete_trash: win_legacy,
                    archive: true,
                    repair_recover: win_legacy,
                    mac_write_gated: !is_win,
                },
                "dsh" => HarnessCapabilities {
                    live_speed: true,
                    token_usage: true,
                    quota: false,
                    tool_trace: false,
                    preview: true,
                    backup_import: win_legacy,
                    delete_trash: win_legacy,
                    archive: true,
                    repair_recover: win_legacy,
                    mac_write_gated: !is_win,
                },
                _ => HarnessCapabilities {
                    live_speed: false,
                    token_usage: false,
                    quota: false,
                    tool_trace: false,
                    preview: false,
                    backup_import: false,
                    delete_trash: false,
                    archive: false,
                    repair_recover: false,
                    mac_write_gated: !is_win,
                },
            };
            HarnessDescriptor {
                id: id.to_string(),
                display_name: display_name.to_string(),
                short_name: short_name.to_string(),
                category: category.to_string(),
                brand_color: brand_color.to_string(),
                default_home: home_path.to_string_lossy().to_string(),
                detected,
                source_note: source_note.to_string(),
                capabilities,
            }
        })
        .collect()
}

pub fn format_epoch_ms(ms: i64) -> String {
    let secs = ms / 1000;
    let nanos = ((ms % 1000).max(0) as u32) * 1_000_000;
    Utc.timestamp_opt(secs, nanos)
        .single()
        .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| ms.to_string())
}

pub fn format_iso_short(iso: &str) -> String {
    if let Ok(dt) = DateTime::parse_from_rfc3339(iso) {
        return dt.with_timezone(&Utc).format("%Y-%m-%d %H:%M").to_string();
    }
    iso.chars().take(16).collect()
}

pub fn project_title_from_path(path: &str) -> String {
    let trimmed = path.trim().trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return "Unassigned".to_string();
    }
    Path::new(trimmed)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| trimmed.to_string())
}

/// Native Rust catalog reader for OpenCode, Claude Code, Gemini CLI, and cross-platform fallbacks.
pub fn read_native_catalog(
    provider: &str,
    home_override: Option<&str>,
    _language: &str,
) -> Result<NativeCatalog, String> {
    let home = home_override
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_home_for(provider));
    if !home.is_dir() {
        return Ok(NativeCatalog {
            provider: provider.to_string(),
            home: home.to_string_lossy().to_string(),
            projects: Vec::new(),
            warnings: vec![format!("Data folder not found: {}", home.display())],
        });
    }
    match provider {
        "opencode" => read_opencode_catalog(&home),
        "claude-code" => read_claude_code_catalog(&home),
        "gemini-cli" => read_gemini_cli_catalog(&home),
        "antigravity" => read_antigravity_native_catalog(&home),
        "codex" => read_codex_native_catalog(&home),
        "dsh" => read_dsh_native_catalog(&home),
        _ => Err(format!("Unsupported provider: {provider}")),
    }
}

fn read_opencode_catalog(home: &Path) -> Result<NativeCatalog, String> {
    let db_path = home.join("opencode.db");
    let mut warnings = Vec::new();
    let mut projects_map: BTreeMap<String, NativeProject> = BTreeMap::new();
    if !db_path.is_file() {
        warnings.push("未找到 opencode.db".to_string());
        return Ok(NativeCatalog {
            provider: "opencode".into(),
            home: home.to_string_lossy().into(),
            projects: Vec::new(),
            warnings,
        });
    }
    let snap = open_sqlite_readonly_snapshot(&db_path)?;
    let mut project_dirs: HashMap<String, (String, String)> = HashMap::new();
    if let Ok(mut stmt) = snap
        .conn
        .prepare("SELECT id, COALESCE(worktree, ''), COALESCE(name, '') FROM project")
    {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        }) {
            for row in rows.flatten() {
                project_dirs.insert(row.0, (row.1, row.2));
            }
        }
    }

    let mut stmt = snap
        .conn
        .prepare(
            "SELECT id, COALESCE(project_id, ''), parent_id, COALESCE(directory, ''), COALESCE(title, ''), \
             COALESCE(time_updated, time_created, 0), time_archived \
             FROM session ORDER BY COALESCE(time_updated, time_created, 0) DESC",
        )
        .map_err(|e| e.to_string())?;

    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, Option<i64>>(6)?,
            ))
        })
        .map_err(|e| e.to_string())?;

    let db_size = fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
    let mut session_count = 0usize;
    let mut all_sessions = Vec::new();
    for r in rows.flatten() {
        session_count += 1;
        all_sessions.push(r);
    }
    let approx_bytes = if session_count > 0 {
        db_size / session_count as u64
    } else {
        0
    };

    for (id, proj_id, parent_id, dir, title, updated_ms, archived_at) in all_sessions {
        let (proj_path, proj_name) = if !dir.is_empty() {
            (dir.clone(), project_title_from_path(&dir))
        } else if let Some((wt, nm)) = project_dirs.get(&proj_id) {
            (
                wt.clone(),
                if nm.is_empty() {
                    project_title_from_path(wt)
                } else {
                    nm.clone()
                },
            )
        } else {
            (String::new(), "OpenCode".to_string())
        };
        let key = if !proj_path.is_empty() {
            if !proj_id.is_empty() {
                format!("{proj_id}::{proj_path}")
            } else {
                proj_path.clone()
            }
        } else if !proj_id.is_empty() {
            proj_id.clone()
        } else {
            "opencode-default".to_string()
        };
        let entry = projects_map.entry(key.clone()).or_insert_with(|| NativeProject {
            id: key,
            title: proj_name,
            path: proj_path.clone(),
            sessions: Vec::new(),
            can_backup_files: false,
        });
        entry.sessions.push(NativeSession {
            id: id.clone(),
            title: if title.trim().is_empty() {
                id.clone()
            } else {
                title
            },
            path: db_path.to_string_lossy().to_string(),
            archived: archived_at.is_some(),
            subagent: parent_id.as_deref().map(|s| !s.is_empty()).unwrap_or(false),
            parent_id,
            parent_title: None,
            updated: format_epoch_ms(updated_ms),
            bytes: approx_bytes,
            source: "OpenCode".to_string(),
            compressed: false,
            workspace_roots: Vec::new(),
        });
    }

    Ok(NativeCatalog {
        provider: "opencode".to_string(),
        home: home.to_string_lossy().to_string(),
        projects: projects_map.into_values().collect(),
        warnings,
    })
}

// Claude may reuse a parent sessionId for several physical agent logs. Keep
// the same identity in the vault, search, live monitor and usage reports.
pub(crate) fn claude_identity(
    path: &Path, raw_id: &str, sidechain: bool, parent: Option<String>,
) -> (String, Option<String>) {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let raw = if raw_id.is_empty() { stem.as_ref() } else { raw_id };
    if !sidechain && !path.parent().is_some_and(|dir| dir.ends_with("subagents")) {
        return (raw.to_owned(), None);
    }
    if !stem.is_empty() && raw != stem {
        (format!("{raw}::subagent::{stem}"), Some(raw.to_owned()))
    } else {
        (raw.to_owned(), parent)
    }
}

// Only metadata derived from the exact parsed bytes belongs here. File names,
// project mappings, timestamps from metadata and Claude parent paths are
// resolved afresh on every catalog scan. No messages or hashes go to disk.
#[derive(Clone, Default)]
struct CatalogHeader {
    raw_id: Option<String>,
    title: String,
    updated: Option<String>,
    cwd: String,
    sidechain: bool,
    parent: Option<String>,
}

#[derive(Default)]
struct HeaderCache {
    entries: HashMap<[u8; 32], CatalogHeader>,
    order: VecDeque<[u8; 32]>,
}

fn cached_header(
    format: u8,
    bytes: &[u8],
    parse: impl FnOnce() -> Result<CatalogHeader, String>,
) -> Result<CatalogHeader, String> {
    use sha2::{Digest, Sha256};
    static CACHE: OnceLock<Mutex<HeaderCache>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let key: [u8; 32] = Sha256::new().chain_update([format]).chain_update(bytes).finalize().into();
    if let Some(hit) = cache.lock().ok().and_then(|c| c.entries.get(&key).cloned()) {
        return Ok(hit);
    }
    let header = parse()?;
    let size = header.title.len() + header.cwd.len()
        + [&header.raw_id, &header.parent, &header.updated].iter().filter_map(|s| s.as_deref()).map(str::len).sum::<usize>();
    if size <= 2048 {
        if let Ok(mut cache) = cache.lock() {
            if !cache.entries.contains_key(&key) {
                if cache.order.len() >= 2048 {
                    if let Some(old) = cache.order.pop_front() {
                        cache.entries.remove(&old);
                    }
                }
                cache.order.push_back(key);
                cache.entries.insert(key, header.clone());
            }
        }
    }
    Ok(header)
}

fn parse_claude_header(reader: impl BufRead) -> CatalogHeader {
    let mut raw_session_id = None;
    let mut cwd = String::new();
    let mut title = String::new();
    let mut updated = String::new();
    let mut is_sidechain = false;
    let mut parent_uuid = None;
    for line in reader.lines().take(120).flatten() {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(sid) = v.get("sessionId").and_then(|s| s.as_str()) {
            if !sid.is_empty() {
                raw_session_id = Some(sid.to_string());
            }
        }
        if cwd.is_empty() {
            if let Some(c) = v.get("cwd").and_then(|s| s.as_str()) {
                cwd = c.to_string();
            }
        }
        if v.get("isSidechain").and_then(|b| b.as_bool()) == Some(true) {
            is_sidechain = true;
        }
        if parent_uuid.is_none() {
            if let Some(pid) = v.get("parentUuid").and_then(|s| s.as_str()) {
                if !pid.is_empty() {
                    parent_uuid = Some(pid.to_string());
                }
            }
        }
        if let Some(ts) = v.get("timestamp").and_then(|s| s.as_str()) {
            updated = format_iso_short(ts);
        }
        if title.is_empty() && v.get("type").and_then(|s| s.as_str()) == Some("user") {
            if let Some(content) = v.pointer("/message/content") {
                let text = extract_text_from_value(content);
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    title = trimmed.chars().take(80).collect();
                }
            }
        }
    }
    CatalogHeader {
        raw_id: raw_session_id,
        title,
        updated: Some(updated),
        cwd,
        sidechain: is_sidechain,
        parent: parent_uuid,
    }
}

// Bound temporary memory even when a single tool output is huge. The fallback
// replays the buffered prefix and reads the remainder from the same open file.
const HEADER_LIMIT: u64 = 4 * 1024 * 1024;
fn claude_header(file: fs::File) -> Result<CatalogHeader, String> {
    use std::io::Read;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut prefix = Vec::new();
    let mut limited = (&mut reader).take(HEADER_LIMIT + 1);
    for _ in 0..120 {
        if limited.read_until(b'\n', &mut prefix).map_err(|e| e.to_string())? == 0 {
            break;
        }
    }
    if prefix.len() as u64 > HEADER_LIMIT {
        return Ok(parse_claude_header(prefix.as_slice().chain(reader)));
    }
    cached_header(1, &prefix, || Ok(parse_claude_header(prefix.as_slice())))
}

fn gemini_header(path: &Path, size: u64) -> Result<CatalogHeader, String> {
    use std::io::Read;
    let parse = |val: Value| CatalogHeader {
        raw_id: val["sessionId"].as_str().map(str::to_owned),
        title: val["messages"].as_array().into_iter().flatten()
            .find(|m| m.get("type").and_then(Value::as_str) == Some("user"))
            .map(|m| extract_text_from_value(&m["content"]))
            .map(|s| s.trim().chars().take(80).collect())
            .unwrap_or_default(),
        updated: val.get("lastUpdated").or_else(|| val.get("startTime"))
            .and_then(Value::as_str).map(format_iso_short),
        ..CatalogHeader::default()
    };
    if size > HEADER_LIMIT {
        return crate::telemetry::gemini_document(path).map(parse);
    }
    let mut bytes = Vec::with_capacity(size as usize);
    fs::File::open(path).map_err(|e| e.to_string())?
        .take(HEADER_LIMIT + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > HEADER_LIMIT {
        return crate::telemetry::gemini_document(path).map(parse);
    }
    if path.extension().is_some_and(|ext| ext == "jsonl") {
        cached_header(2, &bytes, || crate::telemetry::gemini_jsonl_document(bytes.as_slice()).map(parse))
    } else {
        cached_header(3, &bytes, || serde_json::from_slice(&bytes).map(parse).map_err(|e| e.to_string()))
    }
}

// Keep directory order when publishing results. Independent small headers may
// be read concurrently, but only one worker parses a large document at a time.
fn catalog_headers(
    root: &Path,
    claude: bool,
) -> Vec<(PathBuf, fs::Metadata, Result<CatalogHeader, String>)> {
    let mut files: Vec<_> = WalkDir::new(root)
        .max_depth(if claude { 4 } else { 3 })
        .into_iter()
        .flatten()
        .map(|e| e.into_path())
        .filter(|p| {
            let ext = p.extension().and_then(|e| e.to_str());
            if claude {
                ext == Some("jsonl")
            } else {
                matches!(ext, Some("json" | "jsonl"))
                    && p.parent().is_some_and(|d| d.ends_with("chats"))
            }
        })
        .map(|p| (p, None))
        .collect();
    let large = Mutex::new(());
    let read = |p: &Path| {
        let meta = fs::metadata(p).ok().filter(fs::Metadata::is_file)?;
        let _guard = (meta.len() > HEADER_LIMIT).then(|| large.lock().unwrap_or_else(|e| e.into_inner()));
        let header = if claude {
            claude_header(fs::File::open(p).ok()?)
        } else {
            gemini_header(p, meta.len())
        };
        Some((meta, header))
    };
    let workers = std::thread::available_parallelism().map_or(1, usize::from).min(4);
    if files.len() < 16 || workers == 1 {
        for (path, result) in &mut files {
            *result = read(path);
        }
    } else {
        let chunk_size = files.len().div_ceil(workers);
        std::thread::scope(|scope| {
            for chunk in files.chunks_mut(chunk_size) {
                scope.spawn(|| {
                    for (path, result) in chunk {
                        *result = read(path);
                    }
                });
            }
        });
    }
    files.into_iter().filter_map(|(path, result)| {
        let (meta, header) = result?;
        Some((path, meta, header))
    }).collect()
}

fn read_claude_code_catalog(home: &Path) -> Result<NativeCatalog, String> {
    let projects_root = home.join("projects");
    let mut warnings = Vec::new();
    let mut projects_map: BTreeMap<String, NativeProject> = BTreeMap::new();
    if !projects_root.is_dir() {
        warnings.push("未找到 ~/.claude/projects 目录".to_string());
        return Ok(NativeCatalog {
            provider: "claude-code".into(),
            home: home.to_string_lossy().into(),
            projects: Vec::new(),
            warnings,
        });
    }

    for (path, meta, header) in catalog_headers(&projects_root, true) {
        let p = path.as_path();
        let Ok(header) = header else { continue };
        let raw_session_id = header.raw_id.unwrap_or_default();
        let cwd = header.cwd;
        let title = header.title;
        let mut updated = header.updated.unwrap_or_default();
        let is_sidechain = header.sidechain || p.parent().is_some_and(|d| d.ends_with("subagents"));
        let parent_uuid = header.parent;
        let (session_id, parent_id) = claude_identity(p, &raw_session_id, is_sidechain, parent_uuid);

        if updated.is_empty() {
            if let Ok(mtime) = meta.modified() {
                let dt: DateTime<Utc> = mtime.into();
                updated = dt.format("%Y-%m-%d %H:%M").to_string();
            }
        }
        let proj_key = if !cwd.is_empty() {
            cwd.clone()
        } else {
            p.parent()
                .and_then(|d| d.file_name())
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "claude-code".to_string())
        };
        let proj = projects_map
            .entry(proj_key.clone())
            .or_insert_with(|| NativeProject {
                id: proj_key.clone(),
                title: project_title_from_path(&proj_key),
                path: cwd.clone(),
                sessions: Vec::new(),
                can_backup_files: false,
            });
        proj.sessions.push(NativeSession {
            id: session_id.clone(),
            title: if title.is_empty() { session_id } else { title },
            path: p.to_string_lossy().to_string(),
            archived: false,
            subagent: is_sidechain,
            parent_id,
            parent_title: None,
            updated,
            bytes: meta.len(),
            source: "Claude Code".to_string(),
            compressed: false,
            workspace_roots: Vec::new(),
        });
    }

    for proj in projects_map.values_mut() {
        proj.sessions.sort_by(|a, b| b.updated.cmp(&a.updated));
    }

    Ok(NativeCatalog {
        provider: "claude-code".to_string(),
        home: home.to_string_lossy().to_string(),
        projects: projects_map.into_values().collect(),
        warnings,
    })
}

fn read_gemini_cli_catalog(home: &Path) -> Result<NativeCatalog, String> {
    let mut warnings = Vec::new();
    let mut projects_map: BTreeMap<String, NativeProject> = BTreeMap::new();

    let mut registry = match crate::gemini_projects::GeminiProjects::read(home) {
        Ok(registry) => registry,
        Err(e) => { warnings.push(e); Default::default() }
    };

    for (path, meta, header) in catalog_headers(home, false) {
        let p = path.as_path();
        let Ok(header) = header else {
            warnings.push(format!("无法解析 Gemini CLI 会话: {}", p.display()));
            continue;
        };
        let session_id = header.raw_id
            .unwrap_or_else(|| {
                p.file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default()
            });
        let folder_key = p
            .parent()
            .and_then(|d| d.parent())
            .and_then(|d| d.file_name())
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "gemini-cli".to_string());
        let project_path = match registry.lookup(home, &folder_key) {
            Ok(Some((_, project))) => project.to_owned(),
            Ok(None) => String::new(),
            Err(e) => { if !warnings.contains(&e) { warnings.push(e); } String::new() }
        };
        let title = if header.title.is_empty() { session_id.clone() } else { header.title };
        let updated = header.updated
            .unwrap_or_else(|| {
                meta.modified()
                    .ok()
                    .map(|t| DateTime::<Utc>::from(t).format("%Y-%m-%d %H:%M").to_string())
                    .unwrap_or_default()
            });

        let proj = projects_map
            .entry(folder_key.clone())
            .or_insert_with(|| NativeProject {
                id: folder_key.clone(),
                title: if project_path.is_empty() {
                    folder_key.clone()
                } else {
                    project_title_from_path(&project_path)
                },
                path: project_path.clone(),
                sessions: Vec::new(),
                can_backup_files: false,
            });
        proj.sessions.push(NativeSession {
            id: session_id,
            title,
            path: p.to_string_lossy().to_string(),
            archived: false,
            subagent: false,
            parent_id: None,
            parent_title: None,
            updated,
            bytes: meta.len(),
            source: "Gemini CLI".to_string(),
            compressed: false,
            workspace_roots: Vec::new(),
        });
    }

    for proj in projects_map.values_mut() {
        proj.sessions.sort_by(|a, b| b.updated.cmp(&a.updated));
    }

    Ok(NativeCatalog {
        provider: "gemini-cli".to_string(),
        home: home.to_string_lossy().to_string(),
        projects: projects_map.into_values().collect(),
        warnings,
    })
}

/// Legacy transcript exports omit status. Newer ones contain unfinished steps too.
pub fn antigravity_usage(row: &Value) -> Option<(u64,u64,u64,u64)> {
    if row["type"] != "PLANNER_RESPONSE" || matches!(row["status"].as_str(), Some("PENDING" | "RUNNING" | "GENERATING" | "WAITING" | "QUEUED")) {
        return None;
    }
    let read = row["cache_read_tokens"].as_u64().unwrap_or(0);
    let write = row["cache_write_tokens"].as_u64().unwrap_or(0);
    let input = row["input_tokens"].as_u64().unwrap_or(0) + read + write;
    let output = row["output_tokens"].as_u64().unwrap_or(0);
    (input > 0 || output > 0).then_some((input,output,read,write))
}

pub fn antigravity_transcript(session_dir: &Path) -> PathBuf {
    let logs = session_dir.join(".system_generated").join("logs");
    let compact = logs.join("transcript.jsonl");
    if compact.is_file() {
        compact
    } else {
        logs.join("transcript_full.jsonl")
    }
}

fn read_antigravity_native_catalog(home: &Path) -> Result<NativeCatalog, String> {
    let summaries_db = home.join("conversation_summaries.db");
    let mut warnings = Vec::new();
    let mut projects_map: BTreeMap<String, NativeProject> = BTreeMap::new();
    let mut meta_by_id: HashMap<String, (String, String, Vec<String>, Option<String>)> =
        HashMap::new();

    if summaries_db.is_file() {
        match open_sqlite_readonly_snapshot(&summaries_db) {
            Ok(snap) => {
                match snap.conn.prepare(
                    "SELECT conversation_id, COALESCE(title, ''), COALESCE(last_modified_time, ''), \
                     COALESCE(workspace_uris, ''), parent_conversation_id FROM conversation_summaries",
                ) {
                    Ok(mut stmt) => {
                        if let Ok(rows) = stmt.query_map([], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, Option<String>>(4)?,
                            ))
                        }) {
                            for (id, title, lmt, uris, parent) in rows.flatten() {
                                let ws_roots = all_local_workspaces_from_uris(&uris);
                                meta_by_id
                                    .insert(id, (title, format_iso_short(&lmt), ws_roots, parent));
                            }
                        } else {
                            warnings.push("无法读取 Antigravity conversation_summaries.db 索引".to_string());
                        }
                    }
                    Err(_) => {
                        warnings.push("无法解析 Antigravity conversation_summaries.db 索引".to_string());
                    }
                }
            }
            Err(_) => {
                warnings.push("无法打开 Antigravity conversation_summaries.db 索引".to_string());
            }
        }
    }

    let brain_dir = home.join("brain");
    let conv_dir = home.join("conversations");
    let mut seen_ids = std::collections::HashSet::new();

    if brain_dir.is_dir() {
        if let Ok(entries) = fs::read_dir(&brain_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if !p.is_dir() {
                    continue;
                }
                let id = entry.file_name().to_string_lossy().to_string();
                let transcript = antigravity_transcript(&p);
                if !transcript.is_file() {
                    continue;
                }
                seen_ids.insert(id.clone());
                let bytes = fs::metadata(&transcript).map(|m| m.len()).unwrap_or(0);
                let (title, updated, ws_roots, parent_id) = meta_by_id.get(&id).cloned().unwrap_or_else(|| {
                    let mtime = fs::metadata(&transcript)
                        .and_then(|m| m.modified())
                        .ok()
                        .map(|t| DateTime::<Utc>::from(t).format("%Y-%m-%d %H:%M").to_string())
                        .unwrap_or_default();
                    (id.clone(), mtime, Vec::new(), None)
                });
                let ws = ws_roots.first().cloned().unwrap_or_default();
                let proj_key = if ws.is_empty() { "antigravity-unassigned".to_string() } else { ws.clone() };
                let proj = projects_map.entry(proj_key.clone()).or_insert_with(|| NativeProject {
                    id: proj_key.clone(),
                    title: if ws.is_empty() { "Antigravity".to_string() } else { project_title_from_path(&ws) },
                    path: ws.clone(),
                    sessions: Vec::new(),
                    can_backup_files: false,
                });
                proj.sessions.push(NativeSession {
                    id: id.clone(),
                    title: if title.trim().is_empty() { id } else { title },
                    path: transcript.to_string_lossy().to_string(),
                    archived: false,
                    subagent: parent_id.as_deref().map(|s| !s.is_empty()).unwrap_or(false),
                    parent_id,
                    parent_title: None,
                    updated,
                    bytes,
                    source: "Antigravity".to_string(),
                    compressed: false,
                    workspace_roots: ws_roots,
                });
            }
        }
    }

    if conv_dir.is_dir() {
        if let Ok(entries) = fs::read_dir(&conv_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if !p.is_file() {
                    continue;
                }
                let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
                if ext != "db" && ext != "pb" {
                    continue;
                }
                let id = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                if seen_ids.contains(&id) {
                    continue;
                }
                seen_ids.insert(id.clone());
                let bytes = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                let (title, updated, ws_roots, parent_id) = meta_by_id.get(&id).cloned().unwrap_or_else(|| {
                    let mtime = fs::metadata(&p)
                        .and_then(|m| m.modified())
                        .ok()
                        .map(|t| DateTime::<Utc>::from(t).format("%Y-%m-%d %H:%M").to_string())
                        .unwrap_or_default();
                    (id.clone(), mtime, Vec::new(), None)
                });
                let ws = ws_roots.first().cloned().unwrap_or_default();
                let proj_key = if ws.is_empty() { "antigravity-unassigned".to_string() } else { ws.clone() };
                let proj = projects_map.entry(proj_key.clone()).or_insert_with(|| NativeProject {
                    id: proj_key.clone(),
                    title: if ws.is_empty() { "Antigravity".to_string() } else { project_title_from_path(&ws) },
                    path: ws.clone(),
                    sessions: Vec::new(),
                    can_backup_files: false,
                });
                proj.sessions.push(NativeSession {
                    id: id.clone(),
                    title: if title.trim().is_empty() { id } else { title },
                    path: p.to_string_lossy().to_string(),
                    archived: false,
                    subagent: parent_id.as_deref().map(|s| !s.is_empty()).unwrap_or(false),
                    parent_id,
                    parent_title: None,
                    updated,
                    bytes,
                    source: "Antigravity".to_string(),
                    compressed: false,
                    workspace_roots: ws_roots,
                });
            }
        }
    }

    if projects_map.is_empty() {
        warnings.push("未发现 Antigravity 本地会话文件".to_string());
    }
    for proj in projects_map.values_mut() {
        proj.sessions.sort_by(|a, b| b.updated.cmp(&a.updated));
    }

    Ok(NativeCatalog {
        provider: "antigravity".to_string(),
        home: home.to_string_lossy().to_string(),
        projects: projects_map.into_values().collect(),
        warnings,
    })
}

fn read_codex_native_catalog(home: &Path) -> Result<NativeCatalog, String> {
    let mut warnings = Vec::new();
    let mut projects_map: BTreeMap<String, NativeProject> = BTreeMap::new();
    let roots = [
        (home.join("sessions"), false),
        (home.join("archived_sessions"), true),
    ];

    for (root, archived) in roots {
        if !root.is_dir() {
            continue;
        }
        for entry in WalkDir::new(&root).max_depth(6).into_iter().flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if !crate::codex_log::accepts(p) {
                continue;
            }
            let Ok(meta) = fs::metadata(p) else { continue };
            let Ok(file) = crate::codex_log::open(p) else { continue };
            let reader = BufReader::new(file);

            let mut id = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            let mut cwd = String::new();
            let mut title = String::new();
            let mut subagent = false;

            let mut saw_meta = false;
            for line in reader.lines().take(60).map_while(Result::ok) {
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                let typ = v.get("type").and_then(|s| s.as_str()).unwrap_or("");
                if typ == "session_meta" {
                    if let Some(pl) = v.get("payload") {
                        saw_meta = true;
                        if let Some(sid) = pl.get("id").and_then(|s| s.as_str()) {
                            id = sid.to_string();
                        }
                        if let Some(c) = pl.get("cwd").and_then(|s| s.as_str()) {
                            cwd = c.to_string();
                        }
                        if pl.get("source").and_then(|s| s.get("subagent")).is_some() {
                            subagent = true;
                        }
                    }
                } else if title.is_empty() && typ == "response_item" {
                    if let Some(pl) = v.get("payload") {
                        if pl.get("type").and_then(|s| s.as_str()) == Some("message")
                            && pl.get("role").and_then(|s| s.as_str()) == Some("user")
                        {
                            let t = extract_text_from_value(pl.get("content").unwrap_or(&Value::Null));
                            let trimmed = t.trim();
                            if !trimmed.is_empty() {
                                title = trimmed.chars().take(80).collect();
                            }
                        }
                    }
                }
                if saw_meta && !title.is_empty() { break; }
            }
            let updated = meta
                .modified()
                .ok()
                .map(|t| DateTime::<Utc>::from(t).format("%Y-%m-%d %H:%M").to_string())
                .unwrap_or_default();
            let key = if cwd.is_empty() { "codex-default".to_string() } else { cwd.clone() };
            let proj = projects_map.entry(key.clone()).or_insert_with(|| NativeProject {
                id: key.clone(),
                title: if cwd.is_empty() { "Codex".to_string() } else { project_title_from_path(&cwd) },
                path: cwd.clone(),
                sessions: Vec::new(),
                can_backup_files: false,
            });
            proj.sessions.push(NativeSession {
                id: id.clone(),
                title: if title.is_empty() { id } else { title },
                path: p.to_string_lossy().to_string(),
                archived,
                subagent,
                parent_id: None,
                parent_title: None,
                updated,
                bytes: meta.len(),
                source: "Codex".to_string(),
                compressed: name.ends_with(".zst"),
                workspace_roots: Vec::new(),
            });
        }
    }

    if projects_map.is_empty() {
        warnings.push("未发现 Codex 未压缩会话文件".to_string());
    }
    for proj in projects_map.values_mut() {
        proj.sessions.sort_by(|a, b| b.updated.cmp(&a.updated));
    }

    Ok(NativeCatalog {
        provider: "codex".to_string(),
        home: home.to_string_lossy().to_string(),
        projects: projects_map.into_values().collect(),
        warnings,
    })
}

fn read_dsh_native_catalog(home: &Path) -> Result<NativeCatalog, String> {
    let ws_file = home.join("storages").join("workspace.json");
    let mut warnings = Vec::new();
    let mut projects_map: BTreeMap<String, NativeProject> = BTreeMap::new();
    if !ws_file.is_file() {
        warnings.push("未找到 DSH workspace.json".to_string());
        return Ok(NativeCatalog {
            provider: "dsh".into(),
            home: home.to_string_lossy().into(),
            projects: Vec::new(),
            warnings,
        });
    }
    let raw = fs::read_to_string(&ws_file).map_err(|e| e.to_string())?;
    let ws: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    let archived: std::collections::HashSet<String> = ws
        .pointer("/global/archivedSessionIds")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    let mut membership = HashMap::new();
    if let Some(workspaces) = ws.pointer("/tables/workspaces").and_then(Value::as_object) {
        for (key,w) in workspaces {
            let path=w["path"].as_str().unwrap_or("").to_owned();
            let title=w["title"].as_str().map(String::from).unwrap_or_else(||project_title_from_path(&path));
            for id in w["sessionIds"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                membership.insert(id.to_owned(),key.clone());
            }
            projects_map.insert(key.clone(),NativeProject {id:key.clone(),title,path,sessions:Vec::new(),can_backup_files:false});
        }
    }
    for log in crate::history::history_paths("dsh",home) {
        let Ok(header)=crate::dsh_log::header(&log) else {continue};
        let id=header["id"].as_str().unwrap_or_default();
        let cwd=header["cwd"].as_str().unwrap_or("");
        let key=membership.get(id).cloned().or_else(||projects_map.values().find(|p|p.path==cwd).map(|p|p.id.clone()))
            .unwrap_or_else(||format!("cwd:{cwd}"));
        let project=projects_map.entry(key.clone()).or_insert_with(||NativeProject {
            id:key,title:project_title_from_path(cwd),path:cwd.into(),sessions:Vec::new(),can_backup_files:false });
        let meta=fs::metadata(&log).ok();
        let updated=meta.as_ref().and_then(|m|m.modified().ok()).map(|t|DateTime::<Utc>::from(t).to_rfc3339()).unwrap_or_default();
        let parent_id=header["parentSession"].as_str().map(String::from);
        project.sessions.push(NativeSession {id:id.into(),title:id.into(),path:log.to_string_lossy().into_owned(),
            archived:archived.contains(id), subagent:parent_id.is_some() || header["origin"]=="subagent",parent_id,
            parent_title:None,updated,bytes:meta.map(|m|m.len()).unwrap_or(0),source:"DSH".into(),
            compressed:log.extension().is_some_and(|e|e=="zstd"),
            workspace_roots: if cwd.is_empty() { Vec::new() } else { vec![cwd.into()] } });
    }
    Ok(NativeCatalog {
        provider: "dsh".to_string(),
        home: home.to_string_lossy().to_string(),
        projects: projects_map.into_values().collect(),
        warnings,
    })
}

pub fn all_local_workspaces_from_uris(uris_json: &str) -> Vec<String> {
    let Ok(arr) = serde_json::from_str::<Vec<String>>(uris_json) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for uri in arr {
        let rest = uri
            .strip_prefix("file:///")
            .or_else(|| uri.strip_prefix("file://localhost/"));
        if let Some(rest) = rest {
            let decoded = percent_decode(rest);
            #[cfg(windows)]
            let local = decoded.replace('/', "\\");
            #[cfg(not(windows))]
            let local = format!("/{decoded}");
            if !local.is_empty() && !out.contains(&local) {
                out.push(local);
            }
        }
    }
    out
}

pub fn first_local_workspace_from_uris(uris_json: &str) -> String {
    all_local_workspaces_from_uris(uris_json)
        .into_iter()
        .next()
        .unwrap_or_default()
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

pub fn extract_text_from_value(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        return s.to_string();
    }
    if let Some(arr) = v.as_array() {
        let mut parts = Vec::new();
        for item in arr {
            if let Some(s) = item.as_str() {
                parts.push(s.to_string());
            } else if let Some(t) = item.get("text").and_then(|x| x.as_str()) {
                parts.push(t.to_string());
            } else if let Some(t) = item.get("content").and_then(|x| x.as_str()) {
                parts.push(t.to_string());
            }
        }
        return parts.join("\n");
    }
    if let Some(obj) = v.as_object() {
        if let Some(t) = obj.get("text").and_then(|x| x.as_str()) {
            return t.to_string();
        }
    }
    String::new()
}

const PREVIEW_MAX_CHARS: usize = 100_000;
const INDEX_MAX_CHARS: usize = 2_000_000;

type FileStamp = Option<(u64, SystemTime, [u8; 32])>;

#[derive(Clone, PartialEq, Eq)]
struct PreviewCacheKey {
    provider: String,
    home: PathBuf,
    session_id: String,
    session_path: Option<String>,
    file_stamp: FileStamp,
    wal_stamp: FileStamp,
}

struct CachedPreviewEntry {
    key: PreviewCacheKey,
    messages: Arc<Vec<NativeMessage>>,
    navigation: Arc<Vec<NativeNavItem>>,
    revision_hash: String,
}

static PREVIEW_CACHE: OnceLock<Mutex<VecDeque<CachedPreviewEntry>>> = OnceLock::new();

fn stat_stamp(path: &Path) -> FileStamp {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Seek, SeekFrom};

    let meta = fs::metadata(path).ok()?;
    let len = meta.len();
    let modified = meta.modified().ok()?;
    let mut file = fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    hasher.update(len.to_le_bytes());
    if len <= 256 * 1024 {
        let mut buf = [0u8; 16 * 1024];
        loop {
            let n = file.read(&mut buf).ok()?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
    } else {
        // O(1) boundary sampling (head + middle + tail) detects in-place rewrites without full-file hashing on large transcripts.
        let mut buf = [0u8; 8192];
        for offset in [0u64, len / 2, len.saturating_sub(8192)] {
            if file.seek(SeekFrom::Start(offset)).is_ok() {
                if let Ok(n) = file.read(&mut buf) {
                    hasher.update(&buf[..n]);
                }
            }
        }
    }
    let digest: [u8; 32] = hasher.finalize().into();
    Some((len, modified, digest))
}

fn hash_preview_messages(messages: &[NativeMessage]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update((messages.len() as u64).to_le_bytes());
    for m in messages {
        hasher.update(m.role.as_bytes());
        hasher.update(b"\x1f");
        hasher.update(m.time.as_bytes());
        hasher.update(b"\x1f");
        hasher.update(m.text.as_bytes());
        hasher.update(b"\x1f");
        if let Some(th) = &m.thinking {
            hasher.update(th.as_bytes());
        }
        hasher.update(b"\x1f");
        if let Some(tc) = &m.tool_calls {
            for c in tc {
                hasher.update(c.to_string().as_bytes());
            }
        }
        hasher.update(b"\x1e");
    }
    let hex = format!("{:x}", hasher.finalize());
    hex[..16].to_string()
}

fn preview_stamps(provider: &str, home: &Path, session_path: Option<&str>) -> (FileStamp, FileStamp) {
    if provider == "opencode" {
        let db = home.join("opencode.db");
        return (stat_stamp(&db), stat_stamp(&db.with_extension("db-wal")));
    }
    if let Some(p) = session_path.map(Path::new).filter(|p| p.is_file()) {
        return (stat_stamp(p), None);
    }
    (None, None)
}

/// Used by FTS5 full-text search indexing so keywords beyond the 100,000-character preview bubble cap remain searchable.
pub fn read_native_messages_for_index(
    provider: &str,
    home_override: Option<&str>,
    session_id: &str,
    session_path: Option<&str>,
) -> Result<Vec<NativeMessage>, String> {
    read_native_messages_with_cap(provider, home_override, session_id, session_path, INDEX_MAX_CHARS)
}

fn read_native_messages_with_cap(
    provider: &str,
    home_override: Option<&str>,
    session_id: &str,
    session_path: Option<&str>,
    max_chars: usize,
) -> Result<Vec<NativeMessage>, String> {
    let home = home_override
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_home_for(provider));

    match provider {
        "opencode" => load_opencode_messages(&home, session_id, max_chars),
        "claude-code" => load_claude_code_messages(&home, session_id, session_path, max_chars),
        "gemini-cli" => load_gemini_cli_messages(&home, session_id, session_path, max_chars),
        "antigravity" => load_antigravity_transcript_messages(&home, session_id, session_path, max_chars),
        "dsh" => load_dsh_messages(&home, session_id, session_path, max_chars),
        "codex" => load_codex_messages(&home, session_id, session_path, max_chars),
        _ => Err(format!("Native preview not supported for provider: {provider}")),
    }
}

fn build_navigation(all_messages: &[NativeMessage]) -> Vec<NativeNavItem> {
    let mut navigation = Vec::new();
    // Consecutive user prompts share the next visible answer. Walk backwards
    // so a long unanswered tail does not rescan the rest of the conversation.
    let mut answer = String::new();
    for (idx, msg) in all_messages.iter().enumerate().rev() {
        if msg.role == "assistant" && !msg.text.trim().is_empty() {
            answer = msg.text.chars().take(240).collect();
        }
        if msg.role == "user" {
            navigation.push(NativeNavItem {
                index: idx,
                number: 0,
                question: msg.text.chars().take(160).collect(),
                answer: answer.clone(),
            });
        }
    }
    navigation.reverse();
    for (i, item) in navigation.iter_mut().enumerate() {
        item.number = i + 1;
    }
    navigation
}

/// Native Rust preview reader with bounded, file-mtime-invalidated page cache so long
/// conversations never re-parse on every page turn while always reflecting disk edits immediately.
#[cfg(test)]
pub fn read_native_preview(
    provider: &str,
    home_override: Option<&str>,
    session_id: &str,
    session_path: Option<&str>,
    offset: usize,
) -> Result<NativePreview, String> {
    read_native_preview_page(provider, home_override, session_id, session_path, offset, false)
}

pub fn read_native_preview_page(
    provider: &str,
    home_override: Option<&str>,
    session_id: &str,
    session_path: Option<&str>,
    offset: usize,
    omit_navigation: bool,
) -> Result<NativePreview, String> {
    let home = home_override
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_home_for(provider));
    let (file_stamp, wal_stamp) = preview_stamps(provider, &home, session_path);
    let cache_key = PreviewCacheKey {
        provider: provider.to_string(),
        home,
        session_id: session_id.to_string(),
        session_path: session_path.map(String::from),
        file_stamp,
        wal_stamp,
    };

    let cached = if file_stamp.is_some() {
        PREVIEW_CACHE
            .get_or_init(|| Mutex::new(VecDeque::new()))
            .lock()
            .ok()
            .and_then(|mut q| {
                let pos = q.iter().position(|e| e.key == cache_key)?;
                let entry = q.remove(pos)?;
                let hit = (
                    entry.messages.clone(),
                    entry.navigation.clone(),
                    entry.revision_hash.clone(),
                );
                q.push_front(entry);
                Some(hit)
            })
    } else {
        None
    };

    let (all_messages, navigation, revision_hash) = if let Some(hit) = cached {
        hit
    } else {
        let msgs = Arc::new(read_native_messages_with_cap(
            provider,
            home_override,
            session_id,
            session_path,
            PREVIEW_MAX_CHARS,
        )?);
        let nav = Arc::new(build_navigation(&msgs));
        let rev_hash = hash_preview_messages(&msgs);
        if file_stamp.is_some()
            && preview_stamps(provider, &cache_key.home, session_path) == (file_stamp, wal_stamp)
        {
            if let Ok(mut q) = PREVIEW_CACHE
                .get_or_init(|| Mutex::new(VecDeque::new()))
                .lock()
            {
                // Drop earlier revisions of the same conversation immediately.
                q.retain(|e| e.key.provider != provider || e.key.home != cache_key.home
                    || e.key.session_id != session_id || e.key.session_path != cache_key.session_path);
                if q.len() >= 4 {
                    q.pop_back();
                }
                q.push_front(CachedPreviewEntry {
                    key: cache_key,
                    messages: msgs.clone(),
                    navigation: nav.clone(),
                    revision_hash: rev_hash.clone(),
                });
            }
        }
        (msgs, nav, rev_hash)
    };

    let total = all_messages.len();
    let page_size = 20usize;
    let slice: Vec<NativeMessage> = all_messages
        .iter()
        .skip(offset)
        .take(page_size)
        .cloned()
        .collect();
    let next_offset = (offset + slice.len()).min(total);
    let has_more = next_offset < total;

    Ok(NativePreview {
        revision: format!("{provider}:{session_id}:{total}:{revision_hash}"),
        navigation: if omit_navigation && offset > 0 { Vec::new() } else { (*navigation).clone() },
        messages: slice,
        total,
        next_offset,
        has_more,
    })
}

fn cap_message(text: String, max_chars: usize) -> (String, bool) {
    if text.len() > max_chars {
        if let Some((end, _)) = text.char_indices().nth(max_chars) {
            return (text[..end].to_owned(), true);
        }
    }
    (text, false)
}

fn load_dsh_messages(home: &Path, session_id: &str, session_path: Option<&str>, max_chars: usize) -> Result<Vec<NativeMessage>, String> {
    let root = home.join("sessions").canonicalize().map_err(|e|e.to_string())?;
    let path = Path::new(session_path.ok_or("Missing DSH session path")?).canonicalize().map_err(|e|e.to_string())?;
    if !path.starts_with(root) || !matches!(path.file_name().and_then(|s|s.to_str()), Some("session.v4.jsonl" | "session.v4.jsonl.zstd")) {
        return Err("Invalid DSH session path".into());
    }
    let mut messages = Vec::new();
    let mut matches = false;
    crate::dsh_log::read_records(&path, |v| {
        if v["type"] == "session" {
            matches = v["id"] == session_id && v["version"] == 4;
            return;
        }
        if !matches {return;}
        let data = v.pointer("/data/message").unwrap_or(&v["data"]);
        let role = match v["type"].as_str() {
            Some("user/message") if data.pointer("/source/kind").and_then(Value::as_str).is_none_or(|k|k=="user") => "user",
            Some("assistant/message") => "assistant",
            _ => return,
        };
        let (text,truncated) = cap_message(extract_text_from_value(&data["content"]), max_chars);
        if text.is_empty() {return;}
        messages.push(NativeMessage { role: role.into(), text, truncated,
            time: v["time"].as_i64().and_then(chrono::DateTime::from_timestamp_millis).map(|d|d.to_rfc3339()).unwrap_or_default(),
            model: data.pointer("/source/model").and_then(Value::as_str).map(String::from), thinking: None, tool_calls: None });
    }).map_err(|e|e.to_string())?;
    if !matches {return Err("DSH session header mismatch".into());}
    Ok(messages)
}

// Tool results can be megabytes each. Only keep the fields consumed by the
// preview or telemetry instead of buffering every raw output in the session.
pub(crate) fn opencode_parts(conn: &Connection, session_id: &str, telemetry: bool) -> HashMap<String, Vec<Value>> {
    let mut parts_by_msg: HashMap<String, Vec<Value>> = HashMap::new();
    if let Ok(mut stmt) = conn.prepare_cached(
        "SELECT message_id, data FROM part WHERE session_id = ?1 ORDER BY time_created ASC",
    ) {
        if let Ok(rows) = stmt.query_map([session_id], |r| {
            Ok((r.get::<_, String>(0)?, serde_json::from_str::<Value>(r.get_ref(1)?.as_str()?).ok()))
        }) {
            for (msg_id, part) in rows.flatten() {
                let Some(Value::Object(mut part)) = part else { continue };
                match part.get("type").and_then(Value::as_str) {
                    Some("text") if telemetry => {
                        if !part.get("text").and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty()) {
                            continue;
                        }
                        part.retain(|k, _| k == "type");
                    }
                    Some("text" | "reasoning") if !telemetry => part.retain(|k, _| k == "type" || k == "text"),
                    Some("tool") => {
                        part.retain(|k, _| matches!(k.as_str(), "type" | "tool" | "state"));
                        if let Some(Value::Object(state)) = part.get_mut("state") {
                            state.retain(|k, _| matches!(k.as_str(), "time" | "status")
                                || (telemetry && matches!(k.as_str(), "title" | "input")));
                        }
                    }
                    _ => continue,
                }
                parts_by_msg.entry(msg_id).or_default().push(Value::Object(part));
            }
        }
    }
    parts_by_msg
}

fn load_opencode_messages(home: &Path, session_id: &str, max_chars: usize) -> Result<Vec<NativeMessage>, String> {
    let db_path = home.join("opencode.db");
    let snap = open_sqlite_readonly_snapshot(&db_path)?;
    let mut parts_by_msg = opencode_parts(&snap.conn, session_id, false);

    let mut stmt = snap
        .conn
        .prepare("SELECT id, time_created, data FROM message WHERE session_id = ?1 ORDER BY time_created ASC")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([session_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(|e| e.to_string())?;

    let mut out = Vec::new();
    for (msg_id, created_ms, raw) in rows.flatten() {
        let Ok(v) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let role = match v.get("role").and_then(|s| s.as_str()) {
            Some("user") => "user",
            Some("assistant") => "assistant",
            _ => "notice",
        };
        let model = v
            .get("modelID")
            .and_then(|s| s.as_str())
            .map(String::from);
        let mut text_parts = Vec::new();
        let mut thinking_parts = Vec::new();
        let mut tool_calls = Vec::new();

        if let Some(parts) = parts_by_msg.remove(&msg_id) {
            for p in parts {
                match p.get("type").and_then(|s| s.as_str()).unwrap_or("") {
                    "text" => {
                        if let Some(t) = p.get("text").and_then(|s| s.as_str()) {
                            if !t.trim().is_empty() {
                                text_parts.push(t.to_string());
                            }
                        }
                    }
                    "reasoning" => {
                        if let Some(t) = p.get("text").and_then(|s| s.as_str()) {
                            if !t.trim().is_empty() {
                                thinking_parts.push(t.to_string());
                            }
                        }
                    }
                    "tool" => {
                        let name = p.get("tool").and_then(|s| s.as_str()).unwrap_or("tool");
                        let status = p
                            .pointer("/state/status")
                            .and_then(|s| s.as_str())
                            .unwrap_or("unknown");
                        let start = p.pointer("/state/time/start").and_then(|n| n.as_i64());
                        let end = p.pointer("/state/time/end").and_then(|n| n.as_i64());
                        let duration_ms = match (start, end) {
                            (Some(s), Some(e)) if e >= s => Some(e - s),
                            _ => None,
                        };
                        tool_calls.push(json!({
                            "name": name,
                            "status": status,
                            "durationMs": duration_ms,
                        }));
                    }
                    _ => {}
                }
            }
        }
        let combined = text_parts.join("\n\n");
        if combined.is_empty() && tool_calls.is_empty() && thinking_parts.is_empty() {
            continue;
        }
        let (text, truncated) = cap_message(if combined.is_empty() {
            format!("[调用了 {} 个工具]", tool_calls.len())
        } else {
            combined
        }, max_chars);
        out.push(NativeMessage {
            role: role.to_string(),
            time: format_epoch_ms(created_ms),
            text,
            truncated,
            thinking: if thinking_parts.is_empty() {
                None
            } else {
                Some(thinking_parts.join("\n\n"))
            },
            tool_calls: if tool_calls.is_empty() {
                None
            } else {
                Some(tool_calls)
            },
            model,
        });
    }
    Ok(out)
}

fn load_claude_code_messages(
    home: &Path,
    session_id: &str,
    session_path: Option<&str>,
    max_chars: usize,
) -> Result<Vec<NativeMessage>, String> {
    let lookup_key = session_id
        .split_once("::subagent::")
        .map(|(_, stem)| stem)
        .unwrap_or(session_id);
    let path = session_path
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| find_file_containing_id(&home.join("projects"), lookup_key, "jsonl"))
        .ok_or_else(|| format!("Claude Code session file not found: {session_id}"))?;

    let file = fs::File::open(&path).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    let mut tool_names: HashMap<String, String> = HashMap::new();
    for line in BufReader::new(file).lines().flatten() {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let typ = v.get("type").and_then(|s| s.as_str()).unwrap_or("");
        if typ != "user" && typ != "assistant" {
            continue;
        }
        let time = v
            .get("timestamp")
            .and_then(|s| s.as_str())
            .map(format_iso_short)
            .unwrap_or_default();
        let model = v
            .pointer("/message/model")
            .and_then(|s| s.as_str())
            .map(String::from);
        let content = v.pointer("/message/content").unwrap_or(&Value::Null);

        let mut texts = Vec::new();
        let mut thoughts = Vec::new();
        let mut tools = Vec::new();
        let mut has_plain_text = false;
        let mut has_tool_result = false;

        if let Some(s) = content.as_str() {
            if !s.trim().is_empty() {
                texts.push(s.to_string());
                has_plain_text = true;
            }
        } else if let Some(arr) = content.as_array() {
            for block in arr {
                match block.get("type").and_then(|s| s.as_str()).unwrap_or("") {
                    "text" => {
                        if let Some(t) = block.get("text").and_then(|s| s.as_str()) {
                            if !t.trim().is_empty() {
                                texts.push(t.to_string());
                                has_plain_text = true;
                            }
                        }
                    }
                    "thinking" => {
                        if let Some(t) = block.get("thinking").and_then(|s| s.as_str()) {
                            if !t.trim().is_empty() {
                                thoughts.push(t.to_string());
                            }
                        }
                    }
                    "tool_use" => {
                        let name = block.get("name").and_then(|s| s.as_str()).unwrap_or("tool");
                        let tool_id = block.get("id").and_then(|s| s.as_str());
                        if let Some(tid) = tool_id {
                            if !tid.is_empty() {
                                tool_names.insert(tid.to_string(), name.to_string());
                            }
                        }
                        tools.push(json!({ "id": tool_id, "name": name, "status": "called" }));
                    }
                    "tool_result" => {
                        has_tool_result = true;
                        let tool_use_id = block
                            .get("tool_use_id")
                            .and_then(|s| s.as_str())
                            .unwrap_or("");
                        let name = tool_names
                            .get(tool_use_id)
                            .map(String::as_str)
                            .unwrap_or("tool");
                        let is_error = block
                            .get("is_error")
                            .and_then(|b| b.as_bool())
                            .unwrap_or(false);
                        let status_cn = if is_error { "失败" } else { "成功" };
                        let result_text = extract_text_from_value(
                            block.get("content").unwrap_or(&Value::Null),
                        );
                        let trimmed = result_text.trim();
                        if trimmed.is_empty() {
                            texts.push(format!("[工具结果 · {name} · {status_cn}]"));
                        } else {
                            texts.push(format!("[工具结果 · {name} · {status_cn}]\n{trimmed}"));
                        }
                        tools.push(json!({
                            "id": if tool_use_id.is_empty() { None } else { Some(tool_use_id) },
                            "name": name,
                            "status": if is_error { "error" } else { "completed" },
                        }));
                    }
                    _ => {}
                }
            }
        }

        if texts.is_empty() && tools.is_empty() && thoughts.is_empty() {
            continue;
        }
        let role = if typ == "user" && has_tool_result && !has_plain_text {
            "notice"
        } else {
            typ
        };
        let (text, truncated) = cap_message(if texts.is_empty() {
            format!("[调用了 {} 个工具]", tools.len())
        } else {
            texts.join("\n\n")
        }, max_chars);
        out.push(NativeMessage {
            role: role.to_string(),
            time,
            text,
            truncated,
            thinking: if thoughts.is_empty() {
                None
            } else {
                Some(thoughts.join("\n\n"))
            },
            tool_calls: if tools.is_empty() { None } else { Some(tools) },
            model,
        });
    }
    Ok(out)
}

fn load_gemini_cli_messages(
    home: &Path,
    session_id: &str,
    session_path: Option<&str>,
    max_chars: usize,
) -> Result<Vec<NativeMessage>, String> {
    let path = session_path
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| find_file_containing_id(home, session_id, "jsonl"))
        .or_else(|| find_file_containing_id(home, session_id, "json"))
        .ok_or_else(|| format!("Gemini CLI session file not found: {session_id}"))?;

    let val = crate::telemetry::gemini_document(&path)?;
    let mut out = Vec::new();
    if let Some(msgs) = val.get("messages").and_then(|m| m.as_array()) {
        for m in msgs {
            let role = match m.get("type").and_then(|s| s.as_str()) {
                Some("user") => "user",
                Some("gemini") => "assistant",
                _ => "notice",
            };
            let time = m
                .get("timestamp")
                .and_then(|s| s.as_str())
                .map(format_iso_short)
                .unwrap_or_default();
            let model = m.get("model").and_then(|s| s.as_str()).map(String::from);
            let raw_text = extract_text_from_value(m.get("content").unwrap_or(&Value::Null));
            let thoughts: Vec<String> = m
                .get("thoughts")
                .and_then(|t| t.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| {
                            x.get("description")
                                .or_else(|| x.get("subject"))
                                .and_then(|s| s.as_str())
                                .map(String::from)
                        })
                        .collect()
                })
                .unwrap_or_default();
            let tools: Vec<Value> = m
                .get("toolCalls")
                .and_then(|t| t.as_array())
                .map(|arr| {
                    arr.iter()
                        .map(|tc| {
                            json!({
                                "name": tc.get("name").and_then(|s| s.as_str()).unwrap_or("tool"),
                                "status": tc.get("status").and_then(|s| s.as_str()).unwrap_or("unknown"),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let (text, truncated) = cap_message(if raw_text.trim().is_empty() && !tools.is_empty() {
                format!("[调用了 {} 个工具]", tools.len())
            } else {
                raw_text
            }, max_chars);
            out.push(NativeMessage {
                role: role.to_string(),
                time,
                text,
                truncated,
                thinking: if thoughts.is_empty() {
                    None
                } else {
                    Some(thoughts.join("\n"))
                },
                tool_calls: if tools.is_empty() { None } else { Some(tools) },
                model,
            });
        }
    }
    Ok(out)
}

fn load_antigravity_transcript_messages(
    home: &Path,
    session_id: &str,
    session_path: Option<&str>,
    max_chars: usize,
) -> Result<Vec<NativeMessage>, String> {
    let transcript = antigravity_transcript(&home.join("brain").join(session_id));
    let path = if transcript.is_file() {
        transcript
    } else if let Some(sp) = session_path {
        let p = PathBuf::from(sp);
        if p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            p
        } else {
            return Err("未找到该 Antigravity 会话的 transcript.jsonl 文件".to_string());
        }
    } else {
        return Err("未找到该 Antigravity 会话的 transcript.jsonl 文件".to_string());
    };

    let file = fs::File::open(&path).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for line in BufReader::new(file).lines().flatten() {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let typ = v.get("type").and_then(|s| s.as_str()).unwrap_or("");
        let time = v
            .get("created_at")
            .and_then(|s| s.as_str())
            .map(format_iso_short)
            .unwrap_or_default();
        if typ == "USER_INPUT" {
            let content = v
                .get("content")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .to_string();
            if !content.trim().is_empty() {
                let (text, truncated) = cap_message(content, max_chars);
                out.push(NativeMessage {
                    role: "user".to_string(),
                    time,
                    text,
                    truncated,
                    thinking: None,
                    tool_calls: None,
                    model: None,
                });
            }
        } else if typ == "PLANNER_RESPONSE" {
            let content = v
                .get("content")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .to_string();
            let thinking = v
                .get("thinking")
                .and_then(|s| s.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(String::from);
            let model = v.get("model").and_then(|s| s.as_str()).map(String::from);
            let tool_calls: Vec<Value> = v
                .get("tool_calls")
                .and_then(|tc| tc.as_array())
                .map(|arr| {
                    arr.iter()
                        .map(|c| {
                            json!({
                                "name": c.get("name").and_then(|s| s.as_str()).unwrap_or("tool"),
                                "status": "completed",
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            if content.trim().is_empty() && tool_calls.is_empty() && thinking.is_none() {
                continue;
            }
            let (text, truncated) = cap_message(if content.trim().is_empty() {
                format!(
                    "[模型中间推理步 · 调用了 {} 个工具]",
                    tool_calls.len()
                )
            } else {
                content
            }, max_chars);
            out.push(NativeMessage {
                role: "assistant".to_string(),
                time,
                text,
                truncated,
                thinking,
                tool_calls: if tool_calls.is_empty() {
                    None
                } else {
                    Some(tool_calls)
                },
                model,
            });
        }
    }
    Ok(out)
}

fn load_codex_messages(
    home: &Path,
    session_id: &str,
    session_path: Option<&str>,
    max_chars: usize,
) -> Result<Vec<NativeMessage>, String> {
    let path = session_path
        .map(PathBuf::from)
        .filter(|p| p.is_file() && crate::codex_log::accepts(p))
        .or_else(|| find_file_containing_id(&home.join("sessions"), session_id, "jsonl"))
        .ok_or_else(|| format!("Codex JSONL session not found: {session_id}"))?;

    let file = crate::codex_log::open(&path).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for line in BufReader::new(file).lines().flatten() {
        if !line.contains("\\u") && (!line.contains("response_item") || !line.contains("message")) {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if v.get("type").and_then(|s| s.as_str()) != Some("response_item") {
            continue;
        }
        let Some(pl) = v.get("payload") else { continue };
        let time = v
            .get("timestamp")
            .and_then(|s| s.as_str())
            .map(format_iso_short)
            .unwrap_or_default();
        if pl.get("type").and_then(|s| s.as_str()) == Some("message") {
            let role = match pl.get("role").and_then(|s| s.as_str()) {
                Some("user") => "user",
                Some("assistant") => "assistant",
                _ => continue,
            };
            let raw = extract_text_from_value(pl.get("content").unwrap_or(&Value::Null));
            if raw.trim().is_empty() {
                continue;
            }
            let (text, truncated) = cap_message(raw, max_chars);
            out.push(NativeMessage {
                role: role.to_string(),
                time,
                text,
                truncated,
                thinking: None,
                tool_calls: None,
                model: None,
            });
        }
    }
    Ok(out)
}

fn find_file_containing_id(root: &Path, session_id: &str, ext: &str) -> Option<PathBuf> {
    if !root.is_dir() {
        return None;
    }
    for entry in WalkDir::new(root).max_depth(6).into_iter().flatten() {
        let p = entry.path();
        if p.is_file()
            && p.extension().and_then(|e| e.to_str()) == Some(ext)
            && p.to_string_lossy().contains(session_id)
        {
            return Some(p.to_path_buf());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn navigation_preserves_next_visible_answer_and_unicode_boundaries() {
        let rows: Vec<_> = [("user", "甲"), ("user", "乙"), ("assistant", " "),
            ("notice", "notice"), ("assistant", "答"), ("assistant", "other"), ("user", "尾")]
            .into_iter().map(|(role, text)| NativeMessage {
                role: role.into(), text: text.into(), time: String::new(), truncated: false,
                model: None, thinking: None, tool_calls: None,
            }).collect();
        let nav = build_navigation(&rows);
        assert_eq!(nav.iter().map(|n| (n.index, n.number, n.answer.as_str())).collect::<Vec<_>>(),
            [(0, 1, "答"), (1, 2, "答"), (6, 3, "")]);
        assert_eq!(cap_message("甲💬乙".into(), 2), ("甲💬".into(), true));
        assert_eq!(cap_message("甲💬".into(), 2), ("甲💬".into(), false));
    }

    #[test]
    fn opencode_keeps_only_visible_or_billable_part_fields() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(r#"
            CREATE TABLE part(session_id TEXT, message_id TEXT, time_created INTEGER, data TEXT);
            INSERT INTO part VALUES
            ('s','m',0,'{"type":"text","text":"visible"}'),
            ('s','m',1,'{"type":"reasoning","text":"thought"}'),
            ('s','m',2,'{"type":"tool","tool":"read","state":{"status":"error","time":{"start":2,"end":5},"input":{"a":1},"output":"huge"}}'),
            ('s','m',3,'{"type":"text","text":"  "}'),
            ('s','m',4,'not json');
        "#).unwrap();
        let preview = opencode_parts(&conn, "s", false);
        assert_eq!(preview["m"][0]["text"], "visible");
        assert_eq!(preview["m"][1]["text"], "thought");
        assert_eq!(preview["m"][2]["state"]["time"]["end"], 5);
        assert!(preview["m"][2]["state"].get("input").is_none());
        let metrics = opencode_parts(&conn, "s", true);
        assert_eq!(metrics["m"].len(), 2);
        assert!(metrics["m"][0].get("text").is_none());
        assert_eq!(metrics["m"][1]["state"]["input"]["a"], 1);
        assert_eq!(metrics["m"][1]["state"]["status"], "error");
        assert!(metrics["m"][1]["state"].get("output").is_none());
    }

    #[test]
    fn preview_paging_cache_serves_pages_and_invalidates_on_disk_append() {
        let root = std::env::temp_dir().join(format!(
            "prism-preview-cache-{}-{}",
            std::process::id(),
            crate::telemetry::now_ms()
        ));
        let file = root.join("projects/-demo/long-sess.jsonl");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        {
            let mut f = fs::File::create(&file).unwrap();
            for i in 1..=25 {
                writeln!(
                    f,
                    "{{\"type\":\"user\",\"sessionId\":\"long-sess\",\"cwd\":\"demo\",\"message\":{{\"content\":\"turn {i}\"}}}}"
                )
                .unwrap();
            }
        }
        let home_str = root.to_string_lossy().into_owned();
        let path_str = file.to_string_lossy().into_owned();

        let p1 = read_native_preview("claude-code", Some(&home_str), "long-sess", Some(&path_str), 0)
            .unwrap();
        assert_eq!(p1.total, 25);
        assert_eq!(p1.messages.len(), 20);
        assert!(p1.has_more);
        assert_eq!(p1.next_offset, 20);

        // Page 2 is served from the file-stamp cache.
        let p2 = read_native_preview("claude-code", Some(&home_str), "long-sess", Some(&path_str), 20)
            .unwrap();
        assert_eq!(p2.total, 25);
        assert_eq!(p2.messages.len(), 5);
        assert!(!p2.has_more);
        let compact = read_native_preview_page(
            "claude-code", Some(&home_str), "long-sess", Some(&path_str), 20, true
        ).unwrap();
        assert!(compact.navigation.is_empty());
        assert_eq!(compact.revision, p2.revision);
        assert_eq!(compact.messages[0].text, p2.messages[0].text);

        // Appending a 26th message changes file size/stamp -> cache immediately invalidates!
        {
            let mut f = fs::OpenOptions::new().append(true).open(&file).unwrap();
            writeln!(
                f,
                "{{\"type\":\"assistant\",\"sessionId\":\"long-sess\",\"cwd\":\"demo\",\"message\":{{\"content\":\"turn 26 appended\"}}}}"
            )
            .unwrap();
        }
        let p2_fresh = read_native_preview(
            "claude-code",
            Some(&home_str),
            "long-sess",
            Some(&path_str),
            20,
        )
        .unwrap();
        assert_eq!(p2_fresh.total, 26);
        assert_eq!(p2_fresh.messages.len(), 6);
        assert_eq!(p2_fresh.messages.last().unwrap().text, "turn 26 appended");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn claude_reader_renders_tool_result_linked_to_tool_use_for_success_error_and_multiblock() {
        let root = std::env::temp_dir().join(format!(
            "prism-claude-toolres-{}-{}",
            std::process::id(),
            crate::telemetry::now_ms()
        ));
        let file = root.join("projects/-demo/tool-sess.jsonl");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let lines = [
            serde_json::json!({
                "type": "user",
                "sessionId": "tool-sess",
                "cwd": "/work/demo",
                "timestamp": "2026-12-07T02:00:00Z",
                "message": { "content": "Run diagnostics" }
            }),
            serde_json::json!({
                "type": "assistant",
                "sessionId": "tool-sess",
                "timestamp": "2026-12-07T02:00:01Z",
                "message": {
                    "model": "claude-sonnet-4",
                    "content": [
                        { "type": "tool_use", "id": "toolu_ok", "name": "Bash", "input": { "cmd": "ls" } },
                        { "type": "tool_use", "id": "toolu_err", "name": "Read", "input": { "path": "missing.txt" } }
                    ]
                }
            }),
            serde_json::json!({
                "type": "user",
                "sessionId": "tool-sess",
                "timestamp": "2026-12-07T02:00:02Z",
                "message": {
                    "content": [
                        {
                            "type": "tool_result",
                            "tool_use_id": "toolu_ok",
                            "content": [
                                { "type": "text", "text": "STDOUT_UNIQUE_PART_1" },
                                { "type": "text", "text": "STDOUT_UNIQUE_PART_2" }
                            ]
                        },
                        {
                            "type": "tool_result",
                            "tool_use_id": "toolu_err",
                            "is_error": true,
                            "content": "ERR_FILE_NOT_FOUND_99"
                        }
                    ]
                }
            }),
            serde_json::json!({
                "type": "assistant",
                "sessionId": "tool-sess",
                "timestamp": "2026-12-07T02:00:03Z",
                "message": { "model": "claude-sonnet-4", "content": "All done." }
            }),
        ];
        fs::write(
            &file,
            lines
                .iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join("\n")
                + "\n",
        )
        .unwrap();

        let prev = read_native_preview(
            "claude-code",
            Some(root.to_string_lossy().as_ref()),
            "tool-sess",
            Some(file.to_string_lossy().as_ref()),
            0,
        )
        .unwrap();
        assert_eq!(prev.total, 4);
        assert_eq!(prev.navigation.len(), 1, "tool_result must not pollute user question rail");
        let tr = &prev.messages[2];
        assert_eq!(tr.role, "notice");
        assert!(tr.text.contains("Bash"));
        assert!(tr.text.contains("STDOUT_UNIQUE_PART_1"));
        assert!(tr.text.contains("STDOUT_UNIQUE_PART_2"));
        assert!(tr.text.contains("Read"));
        assert!(tr.text.contains("失败"));
        assert!(tr.text.contains("ERR_FILE_NOT_FOUND_99"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn preview_revision_changes_when_content_rewritten_with_identical_message_count() {
        let root = std::env::temp_dir().join(format!(
            "prism-preview-rev-{}-{}",
            std::process::id(),
            crate::telemetry::now_ms()
        ));
        let file = root.join("projects/-demo/rev-sess.jsonl");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let make_body = |tag: &str| {
            let mut out = String::new();
            for i in 1..=24 {
                out.push_str(&format!(
                    "{{\"type\":\"user\",\"sessionId\":\"rev-sess\",\"cwd\":\"demo\",\"message\":{{\"content\":\"msg {i:02} {tag}\"}}}}\n"
                ));
            }
            out
        };
        fs::write(&file, make_body("OLD1")).unwrap();
        let home_str = root.to_string_lossy().into_owned();
        let path_str = file.to_string_lossy().into_owned();

        let p1 = read_native_preview("claude-code", Some(&home_str), "rev-sess", Some(&path_str), 0)
            .unwrap();
        assert_eq!(p1.total, 24);

        // Rewrite keeping EXACTLY 24 messages and IDENTICAL byte length ("OLD1" -> "NEW2")!
        fs::write(&file, make_body("NEW2")).unwrap();
        let p2 = read_native_preview("claude-code", Some(&home_str), "rev-sess", Some(&path_str), 20)
            .unwrap();
        assert_eq!(p2.total, 24);
        assert_ne!(
            p1.revision, p2.revision,
            "same-count same-size rewrite must produce a distinct preview revision"
        );
        assert!(p2.messages[0].text.contains("NEW2"));

        let _ = fs::remove_dir_all(&root);
    }
}
