#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use chrono::Local;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, VecDeque},
    io::{Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{Emitter, Manager};

mod codex_log;
mod dsh_log;
mod harnesses;
mod gemini_projects;
mod project_paths;
mod pricing;
mod antigravity_models;
mod reference_prices;
mod history;
mod local_archive;
mod local_live;
mod native_export;
mod native_trash;
mod opencode_store;
mod report_cache;
mod search_index;
mod telemetry;
mod updater;
mod window_shell;

// A named lease is a read-only delete plan. Every other operation takes
// the exclusive lease, including deletion with a previously issued token.
static OPERATING: Mutex<Vec<Option<&'static str>>> = Mutex::new(Vec::new());
struct OperationGuard(Option<&'static str>);
impl OperationGuard {
    fn acquire(action: &Operation, provider: &Provider) -> Result<Self, String> {
        let lease = matches!(action, Operation::PlanDelete).then(|| provider.as_str());
        Self::reserve(lease)
    }

    fn reserve(lease: Option<&'static str>) -> Result<Self, String> {
        let mut active = OPERATING.lock().map_err(|_| "Operation lock poisoned")?;
        if !active.is_empty() && (lease.is_none() || active.len() >= 2 ||
            active.contains(&None) || active.contains(&lease)) {
            return Err("Another operation is running".into());
        }
        active.push(lease);
        Ok(Self(lease))
    }
}
impl Drop for OperationGuard {
    fn drop(&mut self) {
        if let Ok(mut active) = OPERATING.lock() {
            active.retain(|lease| *lease != self.0);
        }
    }
}

struct AppRuntimeState {
    live: telemetry::SharedLiveState,
    live_series: Mutex<VecDeque<history::LiveTickPoint>>,
    sse_stop: Mutex<Option<Arc<AtomicBool>>>,
    settings: Mutex<RuntimeSettings>,
    settings_write: Mutex<()>,
    custom_homes: Mutex<HashMap<String, String>>,
    popover_pinned: AtomicBool,
}

struct RuntimeSettings {
    privacy: search_index::PrivacyAndSearchSettings,
    reports: Arc<Reports>,
}

struct Reports {
    files: Mutex<telemetry::FileSummaryCache>,
    history_files: Arc<Mutex<history::HistoryFileCache>>,
    snapshot: report_cache::ReportCache<(), telemetry::TelemetrySnapshot>,
    history:
        report_cache::ReportCache<(chrono::NaiveDate, String, String), history::UsageHistoryReport>,
}

impl Default for Reports {
    fn default() -> Self {
        Self {
            files: Mutex::default(),
            history_files: Arc::new(Mutex::new(history::HistoryFileCache::with_disk(
                search_index::app_data_root().join("usage-history.sqlite"),
            ))),
            snapshot: report_cache::ReportCache::new(1, Duration::from_secs(30)),
            history: report_cache::ReportCache::new(6, Duration::from_secs(12)),
        }
    }
}

impl RuntimeSettings {
    fn sessions_changed(&mut self, provider: &str) {
        // Invalidate completed reports and reject replies from the old generation.
        // Don't make an operation wait for an in-flight scan. Unrelated providers
        // can keep their summaries, subject to the usual file-stamp checks.
        let mut files = self.reports.files.try_lock()
            .map(|mut files| std::mem::take(&mut *files))
            .unwrap_or_default();
        files.invalidate_provider(provider);
        self.reports = Arc::new(Reports {
            files: Mutex::new(files),
            history_files: self.reports.history_files.clone(),
            ..Reports::default()
        });
    }
}

impl AppRuntimeState {
    fn privacy(&self) -> Result<search_index::PrivacyAndSearchSettings, String> {
        Ok(self
            .settings
            .lock()
            .map_err(|_| "State lock poisoned")?
            .privacy
            .clone())
    }

    fn check_reports(&self, reports: &Arc<Reports>) -> Result<(), String> {
        let state = self.settings.lock().map_err(|_| "State lock poisoned")?;
        if Arc::ptr_eq(reports, &state.reports) {
            Ok(())
        } else {
            Err("数据源已更新，请重新刷新。".into())
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
enum Operation {
    Backup,
    PackageInfo,
    Inspect,
    Import,
    Trash,
    Restore,
    Purge,
    PlanTrashProject,
    TrashProject,
    PlanDelete,
    Delete,
    Archive,
    Unarchive,
    Recover,
    PlanRepair,
    Repair,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OperationRequest {
    action: Operation,
    provider: Provider,
    home: Option<String>,
    language: String,
    id: Option<String>,
    ids: Option<Vec<String>>,
    project_ids: Option<Vec<String>>,
    output: Option<String>,
    package: Option<String>,
    target: Option<String>,
    mode: Option<String>,
    conflict: Option<String>,
    token: Option<String>,
    project_mode: Option<String>,
    #[serde(default)]
    include_files: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    include_descendants: Option<bool>,
    #[serde(default)]
    map: bool,
    #[serde(default)]
    restore_files: bool,
    #[serde(default)]
    permanent: bool,
    #[serde(default)]
    batch: bool,
    project_confirmation: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
enum Provider {
    Codex,
    Dsh,
    Antigravity,
    Opencode,
    ClaudeCode,
    GeminiCli,
}

impl Provider {
    fn as_str(&self) -> &'static str {
        match self {
            Provider::Codex => "codex",
            Provider::Dsh => "dsh",
            Provider::Antigravity => "antigravity",
            Provider::Opencode => "opencode",
            Provider::ClaudeCode => "claude-code",
            Provider::GeminiCli => "gemini-cli",
        }
    }

    fn uses_legacy_windows_bridge(&self) -> bool {
        cfg!(windows)
            && matches!(
                self,
                Provider::Codex | Provider::Dsh | Provider::Antigravity
            )
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Action {
    List,
    Preview,
    Storage,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadRequest {
    action: Action,
    provider: Provider,
    home: Option<String>,
    language: String,
    project_id: Option<String>,
    id: Option<String>,
    offset: Option<u32>,
    #[serde(default)]
    omit_navigation: bool,
    session_path: Option<String>,
}

impl ReadRequest {
    fn validate(&self) -> Result<(), String> {
        if self.language != "zh" && self.language != "en" {
            return Err("Unsupported language".into());
        }
        if let Some(home) = &self.home {
            if home.len() > 4096 || (!home.is_empty() && !PathBuf::from(home).is_absolute()) {
                return Err("Data folder must be an absolute path".into());
            }
        }
        if matches!(self.action, Action::Preview)
            && (self.id.as_deref().unwrap_or("").is_empty()
                || self.project_id.as_deref().unwrap_or("").is_empty())
        {
            return Err("Select a conversation first".into());
        }
        if matches!(self.action, Action::Storage)
            && self.project_id.as_deref().unwrap_or("").is_empty()
        {
            return Err("Select a project first".into());
        }
        Ok(())
    }
}

fn engine_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let packaged = app
        .path()
        .resource_dir()
        .map_err(|e| e.to_string())?
        .join("engine/CodexConversationManager.exe");
    if packaged.is_file() {
        return Ok(packaged);
    }
    #[cfg(debug_assertions)]
    {
        let development =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("engine/CodexConversationManager.exe");
        if development.is_file() {
            return Ok(development);
        }
    }
    Err(
        "Missing compatibility engine. Run npm run prepare:engine, then rebuild the desktop app."
            .into(),
    )
}

fn execute(engine: PathBuf, request: ReadRequest) -> Result<serde_json::Value, String> {
    request.validate()?;
    let payload = serde_json::to_vec(&request).map_err(|e| e.to_string())?;
    if payload.len() > 16384 {
        return Err("Request too large".into());
    }
    execute_payload(engine, payload, false)
}

fn execute_payload(
    engine: PathBuf,
    payload: Vec<u8>,
    operation: bool,
) -> Result<serde_json::Value, String> {
    let mut command = Command::new(&engine);
    command
        .arg(if operation {
            "--desktop-operation"
        } else {
            "--desktop-read"
        })
        .current_dir(engine.parent().ok_or("Invalid engine location")?)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("Cannot start compatibility engine: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("Missing engine input")?;
    if let Err(e) = stdin.write_all(&payload) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(e.to_string());
    }
    drop(stdin);
    let stdout = child.stdout.take().ok_or("Missing engine output")?;
    let (notify, done) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = stdout
            .take(32 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes);
        let _ = notify.send(());
        result
    });
    let start = Instant::now();
    // The pipe reader wakes us on EOF. Writes have no cancellation timeout:
    // the engine may be committing an operation or preserving recovery copies.
    let mut eof = false;
    loop {
        let status = if operation { child.wait().map(Some) } else { child.try_wait() };
        match status {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < Duration::from_secs(90) => {
                if eof {
                    std::thread::sleep(Duration::from_millis(2));
                } else {
                    eof = !matches!(done.recv_timeout(Duration::from_millis(100)),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout));
                }
            }
            status => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err(match status {
                    Err(e) => e.to_string(),
                    _ => "Reading timed out. Narrow the data folder and retry.".into(),
                });
            }
        }
    }
    let bytes = reader
        .join()
        .map_err(|_| "Engine output reader failed")?
        .map_err(|e| e.to_string())?;
    if bytes.len() > 32 * 1024 * 1024 {
        return Err("Catalog is too large for this preview".into());
    }
    let mut response: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("Invalid engine response: {e}"))?;
    if response["ok"] != true {
        return Err(response["error"]
            .as_str()
            .unwrap_or("Engine read failed")
            .to_owned());
    }
    Ok(response["result"].take())
}

const ALL_PROVIDER_IDS: &[&str] = &[
    "codex",
    "dsh",
    "antigravity",
    "opencode",
    "claude-code",
    "gemini-cli",
];

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExternalProjectRef {
    provider: String,
    count: usize,
}

#[derive(Clone, Debug, Default)]
struct CrossProviderProjectCheck {
    external_refs: Vec<ExternalProjectRef>,
    unknown_providers: Vec<String>,
    total_external: usize,
}

impl CrossProviderProjectCheck {
    fn is_blocked(&self) -> bool {
        self.total_external > 0 || !self.unknown_providers.is_empty()
    }

    fn block_message(&self, lang: &str) -> String {
        let mut parts = Vec::new();
        if self.total_external > 0 {
            let detail = self
                .external_refs
                .iter()
                .map(|r| format!("{} ({})", r.provider, r.count))
                .collect::<Vec<_>>()
                .join("、");
            if lang == "en" {
                parts.push(format!(
                    "Other sources still reference this folder or a nested folder: {detail} ({} conversations total).",
                    self.total_external
                ));
            } else {
                parts.push(format!(
                    "其他来源仍有对话引用此目录或其父/子目录：{detail}（共 {} 条）。",
                    self.total_external
                ));
            }
        }
        if !self.unknown_providers.is_empty() {
            let detail = self.unknown_providers.join("、");
            if lang == "en" {
                parts.push(format!(
                    "Incomplete index in other source(s) ({detail}); cross-source folder references could not be verified."
                ));
            } else {
                parts.push(format!(
                    "以下来源索引不完整，无法核实是否引用此目录：{detail}。"
                ));
            }
        }
        if lang == "en" {
            parts.push("Project folder deletion is blocked. Set project folders to Keep if you only want to delete conversations.".into());
        } else {
            parts.push("已阻止删除项目目录；如需仅删除对话，请将关联项目目录选项改为「保留」。".into());
        }
        parts.join(" ")
    }
}

fn is_benign_absent_warning(warning: &str) -> bool {
    warning.contains("未找到")
        || warning.contains("未发现")
        || warning.to_ascii_lowercase().contains("not found")
}

/// Checks ALL OTHER configured harnesses for sessions referencing any target folder or its nested/parent folders.
fn check_cross_provider_project_references(
    target_provider: &str,
    target_paths: &[String],
    custom_homes: &HashMap<String, String>,
) -> CrossProviderProjectCheck {
    let mut report = CrossProviderProjectCheck::default();
    if target_paths.is_empty() {
        return report;
    }
    let targets: Vec<_> = target_paths.iter().filter(|p| !p.trim().is_empty())
        .map(|p| project_paths::Directory::resolve(p.as_ref())).collect();
    let mut matches = HashMap::new();
    let mut overlaps = |raw: &str| {
        !raw.trim().is_empty() && *matches.entry(raw.to_owned()).or_insert_with(|| {
            let dir = project_paths::Directory::resolve(raw.as_ref());
            targets.iter().any(|target| target.overlaps(&dir))
        })
    };
    let mut inputs = Vec::new();
    for &prov in ALL_PROVIDER_IDS {
        if prov == target_provider {
            continue;
        }
        let custom = custom_homes.get(prov).filter(|s| !s.trim().is_empty());
        let home = custom
            .map(PathBuf::from)
            .unwrap_or_else(|| harnesses::default_home_for(prov));
        if !home.exists() {
            if custom.is_some() {
                report.unknown_providers.push(prov.to_string());
            }
            continue;
        }
        inputs.push((prov, home.to_string_lossy().into_owned()));
    }
    let mut inspect = |prov: &str, catalog: Result<harnesses::NativeCatalog, String>| {
        match catalog {
            Ok(cat) => {
                if cat.warnings.iter().any(|w| !is_benign_absent_warning(w)) {
                    report.unknown_providers.push(prov.to_string());
                }
                let mut count = 0usize;
                for proj in &cat.projects {
                    let proj_matches = overlaps(&proj.path);
                    for sess in &proj.sessions {
                        let root_matches = sess
                            .workspace_roots
                            .iter()
                            .any(|r| overlaps(r));
                        if proj_matches || root_matches {
                            count += 1;
                        }
                    }
                }
                if count > 0 {
                    report.total_external += count;
                    report.external_refs.push(ExternalProjectRef {
                        provider: prov.to_string(),
                        count,
                    });
                }
            }
            Err(_) => {
                report.unknown_providers.push(prov.to_string());
            }
        }
    };
    // Folder removal still needs every other source. Overlap at most two
    // reads and consume in source order so a large catalog is released early.
    let read = |(provider, home): &(&str, String)| {
        harnesses::read_native_catalog(provider, Some(home), "zh")
    };
    for pair in inputs.chunks(2) {
        std::thread::scope(|scope| {
            let second = pair.get(1).map(|input| scope.spawn(|| read(input)));
            inspect(pair[0].0, read(&pair[0]));
            if let Some(task) = second {
                let catalog = task.join().unwrap_or_else(|_| Err("Scope check failed".into()));
                inspect(pair[1].0, catalog);
            }
        });
    }
    report
}

fn collect_deleted_ids(result: &serde_json::Value, request: &OperationRequest) -> Vec<String> {
    let mut ids = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if let Some(arr) = result.get("affectedIds").and_then(|v| v.as_array()) {
        for v in arr {
            if let Some(s) = v.as_str() {
                if !s.is_empty() && seen.insert(s.to_string()) {
                    ids.push(s.to_string());
                }
            }
        }
    }
    if let Some(req_ids) = &request.ids {
        for s in req_ids {
            if !s.is_empty() && seen.insert(s.clone()) {
                ids.push(s.clone());
            }
        }
    }
    if let Some(single) = &request.id {
        if !single.is_empty() && seen.insert(single.clone()) {
            ids.push(single.clone());
        }
    }
    ids
}

fn purge_index_and_annotate(
    result: &mut serde_json::Value,
    db_path: &std::path::Path,
    provider: &str,
    ids: &[String],
    lang: &str,
) {
    if ids.is_empty() {
        return;
    }
    if let Err(err) = search_index::purge_sessions(db_path, provider, ids) {
        let warning = if lang == "en" {
            format!("Conversations were deleted, but removing them from the full-text search index failed ({err}). Rebuild or clear the index in Search to retry.")
        } else {
            format!("对话已删除，但清理全文索引失败（{err}）。请前往「全文检索」页重试重建或清空索引。")
        };
        if let Some(obj) = result.as_object_mut() {
            obj.insert("indexPurgeWarning".into(), serde_json::json!(warning));
            let next_msg = match obj.get("message").and_then(|m| m.as_str()) {
                Some(prev) if !prev.is_empty() => format!("{prev}\n{warning}"),
                _ => warning,
            };
            obj.insert("message".into(), serde_json::json!(next_msg));
        }
    }
}

fn annotate_cross_provider_plan(
    result: &mut serde_json::Value,
    report: &CrossProviderProjectCheck,
    lang: &str,
) {
    if let Some(obj) = result.as_object_mut() {
        let own_remaining = obj.get("remaining").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        obj.insert(
            "remaining".into(),
            serde_json::json!(own_remaining + report.total_external),
        );
        obj.insert(
            "externalRemaining".into(),
            serde_json::json!(report.total_external),
        );
        obj.insert(
            "externalRefs".into(),
            serde_json::json!(report.external_refs),
        );
        obj.insert(
            "unknownProviders".into(),
            serde_json::json!(report.unknown_providers),
        );
        obj.insert(
            "projectBlocked".into(),
            serde_json::json!(report.is_blocked()),
        );
        if report.is_blocked() {
            obj.insert(
                "projectBlockReason".into(),
                serde_json::json!(report.block_message(lang)),
            );
        }
    }
}

#[tauri::command]
async fn run_operation(
    app: tauri::AppHandle,
    request: OperationRequest,
) -> Result<serde_json::Value, String> {
    ReadRequest {
        action: Action::List,
        provider: request.provider.clone(),
        home: request.home.clone(),
        language: request.language.clone(),
        project_id: None,
        id: None,
        session_path: None,
        offset: None,
        omit_navigation: false,
    }
    .validate()?;
    let source = request.provider.as_str();
    let native_files = matches!(request.provider, Provider::ClaudeCode | Provider::GeminiCli | Provider::Opencode);
    let export = (native_files || request.provider == Provider::Opencode)
        && matches!(request.action, Operation::Backup);
    let import = native_files
        && matches!(
            request.action,
            Operation::Inspect | Operation::Import | Operation::PackageInfo
        );
    let trash = native_files
        && matches!(
            request.action,
            Operation::PlanDelete
                | Operation::Delete
                | Operation::Trash
                | Operation::Restore
                | Operation::Purge
        );
    let archive = (!request.provider.uses_legacy_windows_bridge()
        || request.provider == Provider::Codex)
        && matches!(request.action, Operation::Archive | Operation::Unarchive);
    if export || import || trash || archive {
        let db = app
            .path()
            .app_data_dir()
            .map_err(|e| e.to_string())?
            .join("vault.sqlite");
        let guard = OperationGuard::acquire(&request.action, &request.provider)?;
        let changed = matches!(
            request.action,
            Operation::Import | Operation::Delete | Operation::Restore | Operation::Purge
        );
        let result = tauri::async_runtime::spawn_blocking(move || {
            let _guard = guard;
            let provider = request.provider.as_str();
            let mut result = if export {
                native_export::export(&request).map_err(|e| e.to_string())?
            } else if import {
                native_export::import(&request).map_err(|e| e.to_string())?
            } else if trash {
                if request.provider == Provider::Opencode { opencode_store::operate(&request) } else { native_trash::operate(&request) }.map_err(|e| e.to_string())?
            } else {
                let home = request
                    .home
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| {
                        harnesses::default_home_for(provider)
                            .to_string_lossy()
                            .into_owned()
                    });
                let ids = request.ids.as_deref().unwrap_or_default();
                local_archive::set(
                    &db,
                    provider,
                    &home,
                    ids,
                    matches!(request.action, Operation::Archive),
                )?;
                serde_json::json!({"count":ids.len()})
            };
            if matches!(request.action, Operation::Delete | Operation::Purge) {
                let ids = collect_deleted_ids(&result, &request);
                purge_index_and_annotate(
                    &mut result,
                    &search_index::index_db_path(),
                    provider,
                    &ids,
                    &request.language,
                );
            }
            Ok::<_, String>(result)
        })
        .await
        .map_err(|e| e.to_string())??;
        if changed {
            if let Ok(mut config) = app.state::<AppRuntimeState>().settings.lock() {
                config.sessions_changed(source);
            }
        }
        return Ok(result);
    }
    if !request.provider.uses_legacy_windows_bridge() {
        return Err(format!("{} 尚未接入此操作", request.provider.as_str()));
    }
    let custom_homes = app
        .state::<AppRuntimeState>()
        .custom_homes
        .lock()
        .map(|h| h.clone())
        .unwrap_or_default();
    let project_active = request
        .project_mode
        .as_deref()
        .is_some_and(|m| !m.is_empty() && m != "none");
    let changes_sessions = matches!(
        request.action,
        Operation::Import
            | Operation::Restore
            | Operation::Purge
            | Operation::TrashProject
            | Operation::Delete
            | Operation::Archive
            | Operation::Unarchive
            | Operation::Recover
            | Operation::Repair
    );
    let payload = serde_json::to_vec(&request).map_err(|e| e.to_string())?;
    if payload.len() > 262144 {
        return Err("Request too large".into());
    }
    let engine = engine_path(&app)?;
    let guard = OperationGuard::acquire(&request.action, &request.provider)?;
    let res = tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        let provider = request.provider.as_str();
        // Pre-execution cross-source verification BEFORE allowing ANY project folder deletion!
        if matches!(request.action, Operation::Delete) && project_active {
            let mut plan_req = request.clone();
            plan_req.action = Operation::PlanDelete;
            plan_req.token = None;
            plan_req.project_confirmation = None;
            let plan_payload = serde_json::to_vec(&plan_req).map_err(|e| e.to_string())?;
            let plan_res = execute_payload(engine.clone(), plan_payload, true)?;
            let target_paths: Vec<String> = plan_res
                .get("paths")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let check = check_cross_provider_project_references(provider, &target_paths, &custom_homes);
            if check.is_blocked() {
                return Err(check.block_message(&request.language));
            }
        } else if matches!(request.action, Operation::TrashProject) && project_active {
            let target_paths = if request.provider == Provider::Antigravity {
                let mut plan_req = request.clone();
                plan_req.action = Operation::PlanTrashProject;
                plan_req.token = None;
                plan_req.project_confirmation = None;
                let plan_payload = serde_json::to_vec(&plan_req).map_err(|e| e.to_string())?;
                let plan_res = execute_payload(engine.clone(), plan_payload, true)?;
                plan_res
                    .get("path")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| vec![s.to_string()])
                    .unwrap_or_default()
            } else {
                let mut trash_req = request.clone();
                trash_req.action = Operation::Trash;
                trash_req.id = None;
                trash_req.project_mode = None;
                trash_req.project_confirmation = None;
                let trash_payload = serde_json::to_vec(&trash_req).map_err(|e| e.to_string())?;
                let trash_res = execute_payload(engine.clone(), trash_payload, true)?;
                trash_res
                    .get("items")
                    .and_then(|v| v.as_array())
                    .and_then(|items| {
                        items.iter().find(|it| {
                            it.get("id").and_then(|v| v.as_str()) == request.id.as_deref()
                        })
                    })
                    .and_then(|it| it.get("path").and_then(|v| v.as_str()))
                    .filter(|s| !s.is_empty())
                    .map(|s| vec![s.to_string()])
                    .unwrap_or_default()
            };
            let check = check_cross_provider_project_references(provider, &target_paths, &custom_homes);
            if check.is_blocked() {
                return Err(check.block_message(&request.language));
            }
        }

        let mut result = execute_payload(engine, payload, true)?;

        if matches!(request.action, Operation::PlanDelete) && project_active {
            let target_paths: Vec<String> = result
                .get("paths")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let check = check_cross_provider_project_references(provider, &target_paths, &custom_homes);
            annotate_cross_provider_plan(&mut result, &check, &request.language);
        } else if matches!(request.action, Operation::PlanTrashProject) {
            let target_paths: Vec<String> = result
                .get("path")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| vec![s.to_string()])
                .unwrap_or_default();
            let check = check_cross_provider_project_references(provider, &target_paths, &custom_homes);
            annotate_cross_provider_plan(&mut result, &check, &request.language);
        } else if matches!(request.action, Operation::Delete | Operation::Purge) {
            let ids = collect_deleted_ids(&result, &request);
            purge_index_and_annotate(
                &mut result,
                &search_index::index_db_path(),
                provider,
                &ids,
                &request.language,
            );
        }
        Ok::<_, String>(result)
    })
    .await
    .map_err(|e| e.to_string())??;

    if changes_sessions {
        if let Ok(mut config) = app.state::<AppRuntimeState>().settings.lock() {
            config.sessions_changed(source);
        }
    }
    Ok(res)
}

#[tauri::command]
async fn read_catalog(
    app: tauri::AppHandle,
    request: ReadRequest,
) -> Result<serde_json::Value, String> {
    request.validate()?;
    if matches!(request.action, Action::List) {
        let state = app.state::<AppRuntimeState>();
        let provider = request.provider.as_str();
        let selected = request.home.as_deref().filter(|s| !s.trim().is_empty());
        let changed = {
            let mut homes = state
                .custom_homes
                .lock()
                .map_err(|_| "State lock poisoned")?;
            if homes.get(provider).map(String::as_str) == selected {
                false
            } else {
                if let Some(path) = selected {
                    homes.insert(provider.to_owned(), path.to_owned());
                } else {
                    homes.remove(provider);
                }
                true
            }
        };
        if changed {
            let _edit = state
                .settings_write
                .lock()
                .map_err(|_| "State lock poisoned")?;
            let settings = {
                let mut config = state.settings.lock().map_err(|_| "State lock poisoned")?;
                config.reports = Arc::default();
                config.privacy.clone()
            };
            restart_live_monitor(&app, &state, &settings);
        }
    }
    let archive_db = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("vault.sqlite");
    if !request.provider.uses_legacy_windows_bridge() {
        return tauri::async_runtime::spawn_blocking(move || {
            let p = request.provider.as_str();
            let home = request.home.as_deref();
            match request.action {
                Action::List => {
                    let cat = harnesses::read_native_catalog(p, home, &request.language)?;
                    let mut catalog = serde_json::to_value(cat).map_err(|e| e.to_string())?;
                    local_archive::apply(&archive_db, p, &mut catalog)?;
                    Ok(catalog)
                }
                Action::Preview => {
                    let sid = request.id.as_deref().unwrap_or("");
                    let prev = harnesses::read_native_preview_page(
                        p,
                        home,
                        sid,
                        request.session_path.as_deref(),
                        request.offset.unwrap_or(0) as usize,
                        request.omit_navigation,
                    )?;
                    serde_json::to_value(prev).map_err(|e| e.to_string())
                }
                Action::Storage => Ok(serde_json::json!({
                    "bytes": 0,
                    "files": 0,
                    "directories": 0,
                    "skipped": 0,
                    "error": "只读观测数据源不扫描项目目录磁盘文件。"
                })),
            }
        })
        .await
        .map_err(|e| e.to_string())?;
    }
    let engine = engine_path(&app)?;
    tauri::async_runtime::spawn_blocking(move || {
        let overlay = request.provider == Provider::Codex && matches!(request.action, Action::List);
        let mut result = execute(engine, request)?;
        if overlay {
            local_archive::apply(&archive_db, "codex", &mut result)?;
        }
        Ok(result)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_telemetry_snapshot(
    state: tauri::State<'_, AppRuntimeState>,
    force_refresh: Option<bool>,
) -> Result<telemetry::TelemetrySnapshot, String> {
    let requested_at = Instant::now();
    let (settings, reports) = {
        let config = state.settings.lock().map_err(|_| "State lock poisoned")?;
        (config.privacy.clone(), config.reports.clone())
    };
    let custom_homes = state
        .custom_homes
        .lock()
        .map_err(|_| "State lock poisoned")?
        .clone();
    let worker_reports = reports.clone();
    let snapshot = tauri::async_runtime::spawn_blocking(move || {
        let prices = reference_prices::load(&reference_prices::local_path())?;
        worker_reports.snapshot.get_or_build(
            (),
            requested_at,
            force_refresh.unwrap_or(false),
            || {
                let mut files = worker_reports
                    .files
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                files.set_reference_prices(prices);
                telemetry::build_cached_telemetry_snapshot(
                    &custom_homes,
                    Some(&settings.claude_statusline_path),
                    telemetry::LiveSpeedState::default(),
                    settings.telemetry_enabled,
                    &mut files,
                )
            },
        )
    })
    .await
    .map_err(|e| e.to_string())??;
    state.check_reports(&reports)?;
    let mut snapshot = (*snapshot).clone();
    snapshot.live = get_live_state(state).await?;
    Ok(snapshot)
}

#[tauri::command]
async fn get_live_state(
    state: tauri::State<'_, AppRuntimeState>,
) -> Result<telemetry::LiveSpeedState, String> {
    Ok(state
        .live
        .lock()
        .map_err(|_| "State lock poisoned")?
        .clone())
}

#[tauri::command]
fn save_reference_price(state: tauri::State<'_, AppRuntimeState>, model: String, price: Option<reference_prices::ReferencePrice>) -> Result<(), String> {
    let mut settings = state.settings.lock().map_err(|_| "State lock poisoned")?;
    reference_prices::save(&reference_prices::local_path(), &model, price)?;
    settings.reports = Arc::new(Reports { history_files: settings.reports.history_files.clone(), ..Reports::default() });
    Ok(())
}

#[tauri::command]
async fn get_usage_history(
    state: tauri::State<'_, AppRuntimeState>,
    range_key: Option<String>,
    provider_filter: Option<String>,
) -> Result<history::UsageHistoryReport, String> {
    let requested_at = Instant::now();
    let reports = {
        let config = state.settings.lock().map_err(|_| "State lock poisoned")?;
        if !config.privacy.telemetry_enabled {
            return Err("本地用量监控已暂停。".into());
        }
        config.reports.clone()
    };
    let custom_homes = state
        .custom_homes
        .lock()
        .map_err(|_| "State lock poisoned")?
        .clone();
    let rk = range_key.unwrap_or_else(|| "30d".to_string());
    let pf = provider_filter.unwrap_or_else(|| "all".to_string());
    if !matches!(
        rk.as_str(),
        "today" | "yesterday" | "7d" | "30d" | "90d" | "year" | "all"
    ) || (pf != "all" && !harnesses::is_valid_provider(&pf))
    {
        return Err("Unsupported history filter".into());
    }
    let worker_reports = reports.clone();
    let report = tauri::async_runtime::spawn_blocking(move || {
        let prices = reference_prices::load(&reference_prices::local_path())?;
        let key = (Local::now().date_naive(), rk.clone(), pf.clone());
        worker_reports
            .history
            .get_or_build(key, requested_at, false, || {
                let snap = worker_reports.snapshot.latest();
                let sessions = snap.as_ref().map_or(&[][..], |s| s.sessions.as_slice());
                let mut files = worker_reports
                    .history_files
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                files.reference_prices = prices;
                history::build_usage_history(&custom_homes, &rk, &pf, sessions, &mut files)
            })
    })
    .await
    .map_err(|e| e.to_string())??;
    state.check_reports(&reports)?;
    Ok((*report).clone())
}

#[tauri::command]
async fn get_live_series(
    state: tauri::State<'_, AppRuntimeState>,
) -> Result<Vec<history::LiveTickPoint>, String> {
    let earliest = telemetry::now_ms() - 320_000;
    Ok(state
        .live_series
        .lock()
        .map_err(|_| "State lock poisoned")?
        .iter()
        .filter(|p| p.timestamp_ms >= earliest)
        .cloned()
        .collect())
}

#[tauri::command]
async fn get_session_telemetry(
    state: tauri::State<'_, AppRuntimeState>,
    provider: String,
    session_id: String,
    session_path: Option<String>,
) -> Result<telemetry::SessionTelemetryDetail, String> {
    if !harnesses::is_valid_provider(&provider) {
        return Err("Unsupported provider".into());
    }
    let reports = {
        let config = state.settings.lock().map_err(|_| "State lock poisoned")?;
        if !config.privacy.telemetry_enabled {
            return Err("本地用量监控已暂停。".into());
        }
        config.reports.clone()
    };
    let custom_homes = state
        .custom_homes
        .lock()
        .map_err(|_| "State lock poisoned")?
        .clone();
    let detail = tauri::async_runtime::spawn_blocking(move || {
        let prices = reference_prices::load(&reference_prices::local_path())?;
        telemetry::get_session_telemetry_detail(
            &provider,
            &session_id,
            session_path.as_deref(),
            &custom_homes,
        ).map(|d| d.with_reference_prices(&prices))
    })
    .await
    .map_err(|e| e.to_string())??;
    state.check_reports(&reports)?;
    Ok(detail)
}

#[tauri::command]
async fn get_privacy_settings(
    state: tauri::State<'_, AppRuntimeState>,
) -> Result<search_index::PrivacyAndSearchSettings, String> {
    state.privacy()
}

#[tauri::command]
async fn save_privacy_settings(
    app: tauri::AppHandle,
    settings: search_index::PrivacyAndSearchSettings,
) -> Result<search_index::SearchIndexStatus, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppRuntimeState>();
        let _edit = state
            .settings_write
            .lock()
            .map_err(|_| "State lock poisoned")?;
        search_index::save_settings(&settings)?;
        let previous = {
            let mut config = state.settings.lock().map_err(|_| "State lock poisoned")?;
            let previous = std::mem::replace(&mut config.privacy, settings.clone());
            if previous.telemetry_enabled != settings.telemetry_enabled
                || previous.claude_statusline_path != settings.claude_statusline_path
            {
                config.reports = Arc::default();
            }
            previous
        };
        if previous.telemetry_enabled != settings.telemetry_enabled
            || previous.offline_mode != settings.offline_mode
            || previous.opencode_sse_enabled != settings.opencode_sse_enabled
            || previous.opencode_sse_url != settings.opencode_sse_url
        {
            restart_live_monitor(&app, &state, &settings);
        }
        if previous.orb_enabled != settings.orb_enabled {
            let _ = window_shell::ensure_orb_window(&app, settings.orb_enabled);
        }
        if previous.taskbar_enabled != settings.taskbar_enabled
            || previous.taskbar_offset_x != settings.taskbar_offset_x
        {
            let _ = window_shell::ensure_taskbar_window(
                &app,
                settings.taskbar_enabled,
                settings.taskbar_offset_x,
            );
        }
        if previous.frameless_titlebar != settings.frameless_titlebar {
            let _ = window_shell::set_frameless_titlebar(&app, settings.frameless_titlebar);
        }
        if previous.popover_pinned != settings.popover_pinned {
            state
                .popover_pinned
                .store(settings.popover_pinned, Ordering::SeqCst);
            let _ = app.emit("prism://popover-pin-changed", settings.popover_pinned);
        }
        Ok(search_index::index_status(
            &search_index::index_db_path(),
            &settings,
        ))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_search_status(
    state: tauri::State<'_, AppRuntimeState>,
) -> Result<search_index::SearchIndexStatus, String> {
    let settings = state.privacy()?;
    tauri::async_runtime::spawn_blocking(move || {
        search_index::index_status(&search_index::index_db_path(), &settings)
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn rebuild_search_index(
    state: tauri::State<'_, AppRuntimeState>,
) -> Result<search_index::SearchIndexStatus, String> {
    let settings = state.privacy()?;
    let custom_homes = state
        .custom_homes
        .lock()
        .map_err(|_| "State lock poisoned")?
        .clone();
    tauri::async_runtime::spawn_blocking(move || {
        search_index::rebuild_index(&search_index::index_db_path(), &settings, &custom_homes)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn clear_search_index(
    state: tauri::State<'_, AppRuntimeState>,
) -> Result<search_index::SearchIndexStatus, String> {
    let settings = state.privacy()?;
    tauri::async_runtime::spawn_blocking(move || {
        search_index::clear_index(&search_index::index_db_path())?;
        Ok(search_index::index_status(
            &search_index::index_db_path(),
            &settings,
        ))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn search_conversations(
    state: tauri::State<'_, AppRuntimeState>,
    query: String,
    limit: Option<usize>,
) -> Result<Vec<search_index::SearchHit>, String> {
    let settings = state.privacy()?;
    tauri::async_runtime::spawn_blocking(move || {
        search_index::search_index(
            &search_index::index_db_path(),
            &settings,
            &query,
            limit.unwrap_or(30),
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn set_window_appearance(
    app: tauri::AppHandle,
    glass_mode: String,
    dark: Option<bool>,
) -> Result<(), String> {
    if let Some(main) = app.get_webview_window("main") {
        window_shell::apply_window_material(&main, &glass_mode, dark);
    }
    if let Some(pop) = app.get_webview_window("popover") {
        window_shell::apply_window_material(&pop, &glass_mode, dark);
    }
    let _ = app.emit(
        "prism://appearance-changed",
        serde_json::json!({ "glassMode": glass_mode, "dark": dark }),
    );
    Ok(())
}

#[tauri::command]
async fn resize_widget(window: tauri::WebviewWindow, layout: String) -> Result<(), String> {
    window_shell::resize_widget(&window, &layout).map_err(|e| e.to_string())
}

#[tauri::command]
async fn toggle_hud(app: tauri::AppHandle) -> Result<bool, String> {
    window_shell::toggle_orb_window(&app)
}

#[tauri::command]
async fn toggle_orb(app: tauri::AppHandle) -> Result<bool, String> {
    window_shell::toggle_orb_window(&app)
}

#[tauri::command]
async fn toggle_popover(app: tauri::AppHandle) -> Result<bool, String> {
    window_shell::toggle_popover_window(&app)
}

#[tauri::command]
async fn start_widget_drag(window: tauri::WebviewWindow) -> Result<(), String> {
    window_shell::start_widget_drag(window)
}

#[tauri::command]
async fn get_popover_pinned(state: tauri::State<'_, AppRuntimeState>) -> Result<bool, String> {
    Ok(state.popover_pinned.load(Ordering::SeqCst))
}

#[tauri::command]
async fn set_popover_pinned(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppRuntimeState>,
    pinned: bool,
) -> Result<bool, String> {
    state.popover_pinned.store(pinned, Ordering::SeqCst);
    let _ = app.emit("prism://popover-pin-changed", pinned);
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppRuntimeState>();
        let _write_lock = state
            .settings_write
            .lock()
            .map_err(|_| "State lock poisoned")?;
        let mut next = state.privacy()?;
        next.popover_pinned = pinned;
        search_index::save_settings(&next)?;
        let mut guard = state.settings.lock().map_err(|_| "State lock poisoned")?;
        guard.privacy.popover_pinned = pinned;
        Ok::<bool, String>(pinned)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn set_frameless_titlebar(app: tauri::AppHandle, enabled: bool) -> Result<bool, String> {
    window_shell::set_frameless_titlebar(&app, enabled)
}

#[tauri::command]
async fn toggle_taskbar(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppRuntimeState>,
) -> Result<bool, String> {
    let offset = state
        .settings
        .lock()
        .map(|s| s.privacy.taskbar_offset_x)
        .unwrap_or(0);
    window_shell::toggle_taskbar_window(&app, offset)
}

#[tauri::command]
async fn open_page(app: tauri::AppHandle, page: String) -> Result<(), String> {
    window_shell::open_page_in_main(&app, &page);
    Ok(())
}

#[tauri::command]
async fn focus_session(
    app: tauri::AppHandle,
    provider: String,
    session_id: String,
    session_path: Option<String>,
) -> Result<(), String> {
    if !harnesses::is_valid_provider(&provider) {
        return Err("Unsupported provider".into());
    }
    window_shell::focus_session_in_main(&app, provider, session_id, session_path)
}

fn restart_live_monitor(
    app: &tauri::AppHandle,
    state: &AppRuntimeState,
    settings: &search_index::PrivacyAndSearchSettings,
) {
    if let Ok(mut stop_guard) = state.sse_stop.lock() {
        if let Some(prev) = stop_guard.take() {
            prev.store(true, Ordering::SeqCst);
        }
        let enabled = settings.telemetry_enabled
            && settings.opencode_sse_enabled
            && !settings.offline_mode
            && !settings.opencode_sse_url.trim().is_empty();
        let reset = telemetry::LiveSpeedState {
            sse_url: settings.opencode_sse_url.clone(),
            note: if !settings.telemetry_enabled {
                "本地用量监控已暂停"
            } else {
                "等待本地会话活动"
            }
            .into(),
            ..Default::default()
        };
        if let Ok(mut live) = state.live.lock() {
            *live = reset.clone();
        }
        if !settings.telemetry_enabled {
            if let Ok(mut series) = state.live_series.lock() {
                series.clear();
            }
            let _ = app.emit("prism://live-series-cleared", ());
        }
        publish_live(app, state, &reset);
        if settings.telemetry_enabled {
            let stop = Arc::new(AtomicBool::new(false));
            *stop_guard = Some(stop.clone());
            let app_handle = app.clone();
            let current = stop.clone();
            let local_app = app.clone();
            let inputs = Arc::new(Mutex::new(LiveInputs {
                local: None,
                sse: reset.clone(),
            }));
            let local_inputs = inputs.clone();
            let homes = state
                .custom_homes
                .lock()
                .map(|h| h.clone())
                .unwrap_or_default();
            local_live::spawn(stop.clone(), homes, move |sample| {
                apply_live_sample(&local_app, &current, &local_inputs, sample, false);
            });
            if !enabled {
                return;
            }
            telemetry::spawn_opencode_sse_listener(
                settings.opencode_sse_url.clone(),
                Arc::new(Mutex::new(reset)),
                stop.clone(),
                move |sample| apply_live_sample(&app_handle, &stop, &inputs, sample, true),
            );
        }
    }
}

struct LiveInputs {
    local: Option<telemetry::LiveSpeedState>,
    sse: telemetry::LiveSpeedState,
}

impl LiveInputs {
    fn update(
        &mut self,
        sample: telemetry::LiveSpeedState,
        from_sse: bool,
    ) -> telemetry::LiveSpeedState {
        let now = sample.updated_at_ms;
        if from_sse {
            self.sse = sample;
        } else {
            self.local = Some(sample);
        }
        // Do not keep a stalled provider's last positive speed alive by
        // stamping it with the other provider's newer heartbeat.
        let fresh = |s: &telemetry::LiveSpeedState| {
            s.active && (s.output_tok_per_sec.is_none()
                || now.saturating_sub(s.updated_at_ms) < 4500)
        };
        let local = self.local.as_ref().filter(|s| fresh(s));
        let sse = fresh(&self.sse).then_some(&self.sse);

        let mut current = match (local, sse) {
            (Some(loc), Some(s)) => {
                // Merge per session ID: only override local OpenCode entries for the exact session IDs
                // currently reported by SSE, so concurrent OpenCode sessions (or Codex + OpenCode) never drop or double-count!
                let mut merged = if loc.provider != "opencode"
                    && loc.output_tok_per_sec.unwrap_or(0.0) >= s.output_tok_per_sec.unwrap_or(0.0)
                {
                    loc.clone()
                } else {
                    s.clone()
                };

                // Collect exact OpenCode session keys owned by SSE.
                let mut sse_keys = std::collections::HashSet::<String>::new();
                for k in s.agent_rates.keys() {
                    sse_keys.insert(k.clone());
                }
                if let Some(sid) = &s.session_id {
                    sse_keys.insert(format!("opencode:{sid}"));
                }

                let mut rates = loc.agent_rates.clone();
                let mut overlapped_rate = 0.0f64;
                let mut overlapped_sessions = 0usize;
                for k in &sse_keys {
                    if let Some(prev) = rates.remove(k) {
                        overlapped_rate += prev;
                        overlapped_sessions += 1;
                    }
                }
                if overlapped_sessions == 0
                    && loc.provider == "opencode"
                    && loc
                        .session_id
                        .as_ref()
                        .is_some_and(|sid| sse_keys.contains(&format!("opencode:{sid}")))
                {
                    overlapped_sessions = 1;
                }

                // Insert all SSE per-session rates (preserving multi-session SSE map!).
                for (k, v) in &s.agent_rates {
                    if *v > 0.0 {
                        rates.insert(k.clone(), *v);
                    }
                }
                if s.agent_rates.is_empty() {
                    if let (Some(sid), Some(sr)) = (&s.session_id, s.output_tok_per_sec) {
                        if sr > 0.0 {
                            rates.insert(format!("opencode:{sid}"), sr);
                        }
                    }
                }

                let loc_residual = (loc.output_tok_per_sec.unwrap_or(0.0) - overlapped_rate).max(0.0);
                let sse_total = s.output_tok_per_sec.unwrap_or(0.0);
                let combined_rate = loc_residual + sse_total;
                merged.output_tok_per_sec = if combined_rate >= 0.05 {
                    Some((combined_rate * 10.0).round() / 10.0)
                } else {
                    None
                };

                let loc_gen_adj = loc.generating_count.saturating_sub(overlapped_sessions);
                let sse_gen = if s.generating_count > 0 || s.tool_count > 0 {
                    s.generating_count
                } else {
                    usize::from(s.active_tool.is_none())
                };
                let sse_tool = if s.generating_count > 0 || s.tool_count > 0 {
                    s.tool_count
                } else {
                    usize::from(s.active_tool.is_some())
                };
                merged.generating_count = (loc_gen_adj + sse_gen).max(rates.len());
                merged.tool_count = loc.tool_count + sse_tool;
                merged.agent_rates = rates;
                merged.updated_at_ms = loc.updated_at_ms.max(s.updated_at_ms);
                merged
            }
            (Some(loc), None) => loc.clone(),
            (None, Some(s)) => {
                let mut out = s.clone();
                if out.generating_count == 0 && out.tool_count == 0 {
                    out.generating_count = usize::from(out.active_tool.is_none());
                    out.tool_count = usize::from(out.active_tool.is_some());
                }
                if let (Some(sid), Some(sr)) = (&out.session_id, out.output_tok_per_sec) {
                    if sr > 0.0 {
                        out.agent_rates.insert(format!("opencode:{sid}"), sr);
                    }
                }
                out
            }
            (None, None) if self.sse.active => telemetry::LiveSpeedState::default(),
            (None, None) => self.sse.clone(),
        };
        current.sse_url.clone_from(&self.sse.sse_url);
        current.sse_connected = self.sse.sse_connected;
        current
    }
}

fn apply_live_sample(
    app: &tauri::AppHandle,
    generation: &Arc<AtomicBool>,
    inputs: &Mutex<LiveInputs>,
    sample: telemetry::LiveSpeedState,
    from_sse: bool,
) {
    let state = app.state::<AppRuntimeState>();
    let Ok(guard) = state.sse_stop.lock() else {
        return;
    };
    if !guard.as_ref().is_some_and(|s| Arc::ptr_eq(s, generation)) {
        return;
    }
    let Ok(mut inputs) = inputs.lock() else {
        return;
    };
    let sample = inputs.update(sample, from_sse);
    if let Ok(mut live) = state.live.lock() {
        *live = sample.clone();
    }
    publish_live(app, &state, &sample);
}

fn record_live_sample(
    series: &mut VecDeque<history::LiveTickPoint>,
    live: &telemetry::LiveSpeedState,
    now: chrono::DateTime<Local>,
) -> Option<history::LiveTickPoint> {
    let at = now.timestamp_millis();
    let (generating, tooling) = if !live.active {
        (0, 0)
    } else if live.generating_count > 0 || live.tool_count > 0 {
        (live.generating_count, live.tool_count)
    } else {
        (
            usize::from(live.active_tool.is_none()),
            usize::from(live.active_tool.is_some()),
        )
    };
    let speed = if live.active && (generating > 0 || (tooling == 0 && live.active_tool.is_none())) {
        live.output_tok_per_sec
    } else {
        None
    };
    match series.back() {
        None if !live.active => return None,
        Some(last)
            if generating == last.generating_count
                && tooling == last.tool_count
                && speed.is_some() == last.tok_per_sec.is_some()
                && (!live.active || (0..1000).contains(&(at - last.timestamp_ms))) =>
        {
            return None
        }
        _ => {}
    }
    let sample = history::LiveTickPoint {
        timestamp_ms: at,
        label: now.format("%H:%M:%S").to_string(),
        tok_per_sec: speed,
        generating_count: generating,
        tool_count: tooling,
    };
    if series.len() == 300 {
        series.pop_front();
    }
    series.push_back(sample.clone());
    Some(sample)
}

fn publish_live(app: &tauri::AppHandle, state: &AppRuntimeState, live: &telemetry::LiveSpeedState) {
    window_shell::update_tray_live_status(app, live);
    let _ = app.emit("prism://live-update", live);
    let point = state
        .live_series
        .lock()
        .ok()
        .and_then(|mut series| record_live_sample(&mut series, live, Local::now()));
    if let Some(point) = point {
        let _ = app.emit("prism://live-tick", point);
    }
}

fn main() {
    if updater::run_helper() {
        return;
    }
    let initial_settings = search_index::load_settings();

    let runtime = AppRuntimeState {
        live: Arc::new(Mutex::new(telemetry::LiveSpeedState {
            sse_url: initial_settings.opencode_sse_url.clone(),
            ..Default::default()
        })),
        live_series: Mutex::default(),
        sse_stop: Mutex::new(None),
        settings: Mutex::new(RuntimeSettings {
            privacy: initial_settings.clone(),
            reports: Arc::default(),
        }),
        settings_write: Mutex::new(()),
        custom_homes: Mutex::new(HashMap::new()),
        popover_pinned: AtomicBool::new(initial_settings.popover_pinned),
    };

    let builder = tauri::Builder::default();
    let context = tauri::generate_context!();
    #[cfg(windows)]
    let (builder, context) = if window_shell::windows_10() {
        // Select the opaque WebView2 surface before Tauri creates the main HWND.
        let mut context = context;
        if let Some(main) = context
            .config_mut()
            .app
            .windows
            .iter_mut()
            .find(|w| w.label == "main")
        {
            main.transparent = false;
            main.shadow = false;
        }
        (
            builder.append_invoke_initialization_script(";window.__PRISM_WIN10__ = true;"),
            context,
        )
    } else {
        (builder, context)
    };
    builder
        .manage(runtime)
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            if let Some(main_win) = app.get_webview_window("main") {
                if let Some(icon) = app.default_window_icon().cloned() {
                    main_win.set_icon(icon)?;
                }
                window_shell::apply_window_material(&main_win, "liquid", None);
            }
            if initial_settings.frameless_titlebar {
                let _ = window_shell::set_frameless_titlebar(app.handle(), true);
            }
            let _ = window_shell::setup_tray(app.handle());
            let state = app.state::<AppRuntimeState>();
            restart_live_monitor(app.handle(), &state, &initial_settings);

            // Auto-spawn Circular Liquid Glass Orb & Windows Taskbar Embedded Pill when enabled!
            if initial_settings.orb_enabled {
                let _ = window_shell::ensure_orb_window(app.handle(), true);
            }
            if initial_settings.taskbar_enabled {
                let _ = window_shell::ensure_taskbar_window(
                    app.handle(),
                    true,
                    initial_settings.taskbar_offset_x,
                );
            }
            let app_for_keeper = app.handle().clone();
            window_shell::spawn_taskbar_zorder_keeper(app_for_keeper.clone(), move || {
                app_for_keeper
                    .try_state::<AppRuntimeState>()
                    .and_then(|s| s.settings.lock().ok().map(|g| g.privacy.taskbar_offset_x))
                    .unwrap_or(0)
            });
            Ok(())
        })
        .on_window_event(|window, event| match event {
            tauri::WindowEvent::CloseRequested { api, .. } => {
                if OPERATING.lock().map(|active| !active.is_empty()).unwrap_or(true) {
                    api.prevent_close();
                } else if window.label() == "main"
                    && window.app_handle().tray_by_id("prism-tray").is_some()
                {
                    if window.hide().is_ok() {
                        api.prevent_close();
                        let _ = window.emit_to("main", "prism://window-visible", false);
                    }
                }
            }
            tauri::WindowEvent::Focused(false) if window.label() == "popover" => {
                if window_shell::is_popover_dragging() {
                    return;
                }
                let pinned = window
                    .app_handle()
                    .try_state::<AppRuntimeState>()
                    .map(|s| s.popover_pinned.load(Ordering::SeqCst))
                    .unwrap_or(false);
                if !pinned {
                    window_shell::hide_popover_on_blur(window.app_handle());
                }
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            read_catalog,
            run_operation,
            get_telemetry_snapshot,
            get_live_state,
            get_usage_history,
            save_reference_price,
            get_live_series,
            get_session_telemetry,
            get_privacy_settings,
            save_privacy_settings,
            get_search_status,
            rebuild_search_index,
            clear_search_index,
            search_conversations,
            set_window_appearance,
            set_frameless_titlebar,
            resize_widget,
            toggle_hud,
            toggle_orb,
            toggle_popover,
            start_widget_drag,
            get_popover_pinned,
            set_popover_pinned,
            toggle_taskbar,
            open_page,
            focus_session,
            updater::check_update,
            updater::install_update
        ])
        .run(context)
        .expect("Unable to start PrismDeck");
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_chart_records_missing_data_and_stops_at_idle() {
        let mut series = VecDeque::new();
        let mut live = telemetry::LiveSpeedState::default();
        let at = Local::now();
        let sample_at = |ms| at + chrono::Duration::milliseconds(ms);
        assert!(record_live_sample(&mut series, &live, at).is_none());
        live.active = true;
        assert_eq!(
            record_live_sample(&mut series, &live, at)
                .unwrap()
                .tok_per_sec,
            None
        );
        live.output_tok_per_sec = Some(18.0);
        assert_eq!(
            record_live_sample(&mut series, &live, sample_at(200))
                .unwrap()
                .tok_per_sec,
            Some(18.0)
        );
        assert!(record_live_sample(&mut series, &live, sample_at(400)).is_none());
        assert!(record_live_sample(&mut series, &live, sample_at(2200)).is_some());
        live.active_tool = Some("read".into());
        assert_eq!(
            record_live_sample(&mut series, &live, sample_at(2300))
                .unwrap()
                .tok_per_sec,
            None
        );
        live.active = false;
        assert_eq!(
            record_live_sample(&mut series, &live, sample_at(2400))
                .unwrap()
                .generating_count,
            0
        );
        assert!(record_live_sample(&mut series, &live, sample_at(60_000)).is_none());
    }
    #[test]
    fn write_actions_and_arbitrary_arguments_are_rejected() {
        for payload in [
            r#"{"action":"delete","provider":"codex","language":"zh"}"#,
            r#"{"action":"list","provider":"other","language":"zh"}"#,
            r#"{"action":"list","provider":"codex","language":"zh","executable":"other.exe"}"#,
        ] {
            assert!(serde_json::from_str::<ReadRequest>(payload).is_err());
        }
    }
    #[test]
    fn read_only_delete_plans_can_overlap_but_writes_stay_exclusive() {
        let plan = OperationGuard::acquire(&Operation::PlanDelete, &Provider::Codex).unwrap();
        assert!(OperationGuard::acquire(&Operation::PlanDelete, &Provider::Codex).is_err());
        let other = OperationGuard::acquire(&Operation::PlanDelete, &Provider::Dsh).unwrap();
        assert!(OperationGuard::acquire(&Operation::PlanDelete, &Provider::Opencode).is_err());
        drop(plan);
        assert!(OperationGuard::acquire(&Operation::Delete, &Provider::Codex).is_err());
        drop(other);
        let _writer = OperationGuard::acquire(&Operation::Delete, &Provider::Codex).unwrap();
        assert!(OperationGuard::acquire(&Operation::Restore, &Provider::Dsh).is_err());
        assert!(OperationGuard::acquire(&Operation::PlanDelete, &Provider::Dsh).is_err());
    }
    #[test]
    fn preview_requires_identity_and_absolute_home() {
        let mut request: ReadRequest =
            serde_json::from_str(r#"{"action":"preview","provider":"dsh","language":"zh"}"#)
                .unwrap();
        assert!(request.validate().is_err());
        request.id = Some("test".into());
        request.project_id = Some("project".into());
        assert!(request.validate().is_ok());
        request.home = Some("../private".into());
        assert!(request.validate().is_err());
    }
    #[test]
    fn new_harnesses_deserialize_cleanly() {
        for p in ["opencode", "claude-code", "gemini-cli"] {
            let payload = format!(r#"{{"action":"list","provider":"{p}","language":"zh"}}"#);
            let req: ReadRequest = serde_json::from_str(&payload).unwrap();
            assert!(req.validate().is_ok());
        }
    }
    #[test]
    fn live_inputs_sums_concurrent_local_and_opencode_sse_without_double_counting() {
        let mut inputs = LiveInputs {
            local: None,
            sse: telemetry::LiveSpeedState::default(),
        };
        let mut local = telemetry::LiveSpeedState {
            active: true,
            provider: "codex".into(),
            session_id: Some("c1".into()),
            output_tok_per_sec: Some(90.0),
            generating_count: 1,
            tool_count: 0,
            updated_at_ms: 10_000,
            ..Default::default()
        };
        local.agent_rates.insert("codex:c1".into(), 60.0);
        local.agent_rates.insert("opencode:oc1".into(), 30.0);
        let sse = telemetry::LiveSpeedState {
            active: true,
            provider: "opencode".into(),
            session_id: Some("oc1".into()),
            output_tok_per_sec: Some(45.0),
            generating_count: 1,
            tool_count: 0,
            sse_connected: true,
            updated_at_ms: 10_100,
            ..Default::default()
        };
        inputs.update(local, false);
        let merged = inputs.update(sse, true);
        // Local 90 - duplicate opencode SQLite 30 + live SSE 45 = 105.0 tok/s!
        assert_eq!(merged.output_tok_per_sec, Some(105.0));
        assert_eq!(merged.generating_count, 2);
        assert_eq!(merged.agent_rates.get("codex:c1"), Some(&60.0));
        assert_eq!(merged.agent_rates.get("opencode:oc1"), Some(&45.0));
        let idle = inputs.update(telemetry::LiveSpeedState {
            updated_at_ms: 15_000,
            ..Default::default()
        }, false);
        assert!(!idle.active);
        assert_eq!(idle.output_tok_per_sec, None);
        assert!(idle.agent_rates.is_empty());
    }

    #[test]
    fn live_inputs_preserves_other_local_opencode_sessions_during_concurrent_sse() {
        let mut inputs = LiveInputs {
            local: None,
            sse: telemetry::LiveSpeedState::default(),
        };
        let mut local = telemetry::LiveSpeedState {
            active: true,
            provider: "codex".into(),
            session_id: Some("c1".into()),
            output_tok_per_sec: Some(85.0),
            generating_count: 3,
            tool_count: 0,
            updated_at_ms: 10_000,
            ..Default::default()
        };
        local.agent_rates.insert("codex:c1".into(), 50.0);
        local.agent_rates.insert("opencode:oc1".into(), 20.0);
        local.agent_rates.insert("opencode:oc2".into(), 15.0);

        let mut sse = telemetry::LiveSpeedState {
            active: true,
            provider: "opencode".into(),
            session_id: Some("oc3".into()),
            output_tok_per_sec: Some(55.0),
            generating_count: 2,
            tool_count: 0,
            sse_connected: true,
            updated_at_ms: 10_100,
            ..Default::default()
        };
        sse.agent_rates.insert("opencode:oc1".into(), 30.0);
        sse.agent_rates.insert("opencode:oc3".into(), 25.0);

        inputs.update(local, false);
        let merged = inputs.update(sse, true);
        // Only overlapping opencode:oc1 (20) is replaced by SSE (30); opencode:oc2 (15) & codex:c1 (50) & opencode:oc3 (25) ALL survive!
        assert_eq!(merged.output_tok_per_sec, Some(120.0));
        assert_eq!(merged.generating_count, 4);
        assert_eq!(merged.agent_rates.get("codex:c1"), Some(&50.0));
        assert_eq!(merged.agent_rates.get("opencode:oc1"), Some(&30.0));
        assert_eq!(merged.agent_rates.get("opencode:oc2"), Some(&15.0));
        assert_eq!(merged.agent_rates.get("opencode:oc3"), Some(&25.0));
    }

    #[test]
    fn cross_provider_project_check_detects_shared_nested_folders_and_unknown_sources() {
        let root = std::env::temp_dir().join(format!(
            "prism-cross-ref-{}-{}",
            std::process::id(),
            telemetry::now_ms()
        ));
        let shared_dir = root.join("workspace/shared-app");
        let nested_dir = shared_dir.join("packages/web");
        std::fs::create_dir_all(&nested_dir).unwrap();

        // Populate Claude Code home with 2 sessions: one on exact shared_dir, one on nested_dir.
        let claude_home = root.join("claude-home");
        let claude_proj = claude_home.join("projects/-shared");
        std::fs::create_dir_all(&claude_proj).unwrap();
        std::fs::write(
            claude_proj.join("s1.jsonl"),
            format!(
                "{{\"type\":\"user\",\"sessionId\":\"s1\",\"cwd\":{},\"message\":{{\"content\":\"hi\"}}}}\n",
                serde_json::to_string(&shared_dir.to_string_lossy()).unwrap()
            ),
        )
        .unwrap();
        std::fs::write(
            claude_proj.join("s2.jsonl"),
            format!(
                "{{\"type\":\"user\",\"sessionId\":\"s2\",\"cwd\":{},\"message\":{{\"content\":\"nested\"}}}}\n",
                serde_json::to_string(&nested_dir.to_string_lossy()).unwrap()
            ),
        )
        .unwrap();

        // Point every other provider to clean empty dirs so real machine homes never affect the test.
        let mut homes = HashMap::new();
        for p in ALL_PROVIDER_IDS {
            let h = root.join(format!("empty-{p}"));
            std::fs::create_dir_all(&h).unwrap();
            homes.insert((*p).to_string(), h.to_string_lossy().into_owned());
        }
        homes.insert(
            "claude-code".into(),
            claude_home.to_string_lossy().into_owned(),
        );

        let target = vec![shared_dir.to_string_lossy().into_owned()];
        let check = check_cross_provider_project_references("codex", &target, &homes);
        assert!(check.is_blocked());
        assert_eq!(check.total_external, 2);
        assert_eq!(check.external_refs.len(), 1);
        assert_eq!(check.external_refs[0].provider, "claude-code");
        assert_eq!(check.external_refs[0].count, 2);

        let mut plan = serde_json::json!({ "remaining": 0, "paths": target });
        annotate_cross_provider_plan(&mut plan, &check, "zh");
        assert_eq!(plan["remaining"], 2);
        assert_eq!(plan["externalRemaining"], 2);
        assert_eq!(plan["projectBlocked"], true);

        // Missing custom home for another provider marks it unknown and blocks folder deletion!
        homes.insert(
            "dsh".into(),
            root.join("missing-dsh-home").to_string_lossy().into_owned(),
        );
        let unrelated = vec![root.join("unrelated-dir").to_string_lossy().into_owned()];
        let unknown_check = check_cross_provider_project_references("codex", &unrelated, &homes);
        assert!(unknown_check.is_blocked());
        assert!(unknown_check.unknown_providers.contains(&"dsh".to_string()));

        // Clean independent folder with valid empty homes is NOT blocked.
        let ok_dsh = root.join("ok-dsh");
        std::fs::create_dir_all(&ok_dsh).unwrap();
        homes.insert("dsh".into(), ok_dsh.to_string_lossy().into_owned());
        let ok_check = check_cross_provider_project_references("codex", &unrelated, &homes);
        assert!(!ok_check.is_blocked());
        assert_eq!(ok_check.total_external, 0);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn purge_index_removes_descendants_from_affected_ids_and_surfaces_errors() {
        let root = std::env::temp_dir().join(format!(
            "prism-purge-desc-{}-{}",
            std::process::id(),
            telemetry::now_ms()
        ));
        let db = root.join("fts.db");
        let conn = search_index::open_index_db(&db).unwrap();
        for (id, word) in [
            ("p-root", "UNIQUE_PARENT_TOKEN"),
            ("c-child", "UNIQUE_CHILD_TOKEN"),
            ("g-grand", "UNIQUE_GRANDCHILD_TOKEN"),
        ] {
            conn.execute(
                "INSERT INTO sessions_fts (provider, session_id, project_title, project_path, session_path, title, body)
                 VALUES ('codex', ?1, 'Proj', '/work/proj', '/tmp/x.jsonl', ?1, ?2)",
                rusqlite::params![id, word],
            )
            .unwrap();
        }
        drop(conn);

        let settings = search_index::PrivacyAndSearchSettings {
            content_index_enabled: true,
            ..Default::default()
        };
        let req: OperationRequest = serde_json::from_value(serde_json::json!({
            "action": "delete",
            "provider": "codex",
            "language": "zh",
            "ids": ["p-root"]
        }))
        .unwrap();
        let mut engine_result = serde_json::json!({
            "message": "已处理 3 条对话。",
            "affectedIds": ["p-root", "c-child", "g-grand"]
        });
        let ids = collect_deleted_ids(&engine_result, &req);
        purge_index_and_annotate(&mut engine_result, &db, "codex", &ids, "zh");
        assert!(engine_result.get("indexPurgeWarning").is_none());
        for word in [
            "UNIQUE_PARENT_TOKEN",
            "UNIQUE_CHILD_TOKEN",
            "UNIQUE_GRANDCHILD_TOKEN",
        ] {
            assert!(search_index::search_index(&db, &settings, word, 10)
                .unwrap()
                .is_empty());
        }

        // Force a purge failure by passing a directory path as the DB file -> warning MUST be surfaced!
        let bad_db = root.join("is-a-directory");
        std::fs::create_dir_all(&bad_db).unwrap();
        // Create a dummy file inside? No, purge_sessions checks `db_path.is_file()` first!
        // Create a corrupted non-SQLite file at `corrupt.db` so `open_index_db` fails cleanly.
        let corrupt_db = root.join("corrupt.db");
        std::fs::write(&corrupt_db, b"not-a-valid-sqlite-database-header").unwrap();
        let mut fail_result = serde_json::json!({ "message": "已处理 1 条对话。" });
        purge_index_and_annotate(&mut fail_result, &corrupt_db, "codex", &["p-root".into()], "zh");
        assert!(fail_result["indexPurgeWarning"].as_str().is_some());
        assert!(fail_result["message"]
            .as_str()
            .unwrap()
            .contains("清理全文索引失败"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cross_provider_project_check_catches_antigravity_secondary_workspace_root() {
        let root = std::env::temp_dir().join(format!(
            "prism-ag-multiroot-{}-{}",
            std::process::id(),
            telemetry::now_ms()
        ));
        let ag_home = root.join("ag-home");
        std::fs::create_dir_all(ag_home.join("conversations")).unwrap();
        let conv_id = "11111111-1111-4111-8111-111111111111";
        std::fs::write(ag_home.join("conversations").join(format!("{conv_id}.db")), b"stub").unwrap();

        let dir_a = root.join("workspace-a");
        let dir_b = root.join("Équipe");
        let dir_c = root.join("workspace-c");
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        std::fs::create_dir_all(&dir_c).unwrap();
        let to_uri = |p: &std::path::Path| {
            let s = p.to_string_lossy().replace('\\', "/");
            format!("file:///{}", s.trim_start_matches('/'))
        };
        let uris_json = serde_json::json!([to_uri(&dir_a), to_uri(&dir_b)]).to_string();
        {
            let conn = rusqlite::Connection::open(ag_home.join("conversation_summaries.db")).unwrap();
            conn.execute_batch(
                "CREATE TABLE conversation_summaries(
                    conversation_id TEXT PRIMARY KEY,
                    title TEXT,
                    workspace_uris TEXT,
                    project_id TEXT,
                    parent_conversation_id TEXT,
                    step_count INTEGER,
                    last_modified_time TEXT,
                    extra TEXT
                );",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO conversation_summaries VALUES (?1, 'Multi-root AG', ?2, 'p1', NULL, 2, '2026-12-07T00:00:00Z', NULL)",
                rusqlite::params![conv_id, uris_json],
            )
            .unwrap();
        }

        let mut homes = HashMap::new();
        for p in ALL_PROVIDER_IDS {
            let h = root.join(format!("empty-{p}"));
            std::fs::create_dir_all(&h).unwrap();
            homes.insert((*p).to_string(), h.to_string_lossy().into_owned());
        }
        homes.insert("antigravity".into(), ag_home.to_string_lossy().into_owned());

        // Directory B is SECOND in workspace_uris -> MUST still be caught and blocked!
        let check_b = check_cross_provider_project_references(
            "codex",
            &[dir_b.to_string_lossy().into_owned()],
            &homes,
        );
        assert!(check_b.is_blocked(), "secondary workspace root B must block deletion");
        assert_eq!(check_b.total_external, 1);
        assert_eq!(check_b.external_refs[0].provider, "antigravity");

        #[cfg(windows)]
        {
            let alternate = root.join("équipe");
            let check = check_cross_provider_project_references(
                "codex", &[alternate.to_string_lossy().into_owned()], &homes,
            );
            // Respect the actual volume, including case-sensitive directories.
            assert_eq!(check.is_blocked(), alternate.exists());
        }

        // Directory A (first root) is also caught.
        let check_a = check_cross_provider_project_references(
            "codex",
            &[dir_a.to_string_lossy().into_owned()],
            &homes,
        );
        assert!(check_a.is_blocked());
        assert_eq!(check_a.total_external, 1);

        // Unrelated directory C is NOT blocked.
        let check_c = check_cross_provider_project_references(
            "codex",
            &[dir_c.to_string_lossy().into_owned()],
            &homes,
        );
        assert!(!check_c.is_blocked());
        assert_eq!(check_c.total_external, 0);

        let _ = std::fs::remove_dir_all(&root);
    }
}
