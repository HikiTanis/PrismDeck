use crate::harnesses::{read_native_catalog, read_native_messages_for_index};
use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
};

#[derive(Default)]
struct DbSyncState {
    writer: Mutex<()>,
    generation: AtomicU64,
}

static DB_SYNC: OnceLock<Mutex<HashMap<String, Arc<DbSyncState>>>> = OnceLock::new();
static SETTINGS_WRITER: Mutex<()> = Mutex::new(());

fn db_sync(db_path: &Path) -> Arc<DbSyncState> {
    let key = normalize_path_cmp(&db_path.to_string_lossy());
    let map = DB_SYNC.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .entry(key)
        .or_insert_with(|| Arc::new(DbSyncState::default()))
        .clone()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivacyAndSearchSettings {
    pub telemetry_enabled: bool,
    pub content_index_enabled: bool, // Strictly opt-in (default: false) and independent from telemetry!
    pub offline_mode: bool,
    pub excluded_projects: Vec<String>,
    pub opencode_sse_url: String,
    pub opencode_sse_enabled: bool,
    pub claude_statusline_path: String,
    #[serde(default = "default_true")]
    pub orb_enabled: bool,
    #[serde(default = "default_true")]
    pub taskbar_enabled: bool,
    #[serde(default)]
    pub taskbar_offset_x: i32,
    #[serde(default = "default_frameless_titlebar")]
    pub frameless_titlebar: bool,
    #[serde(default)]
    pub popover_pinned: bool,
}

fn default_true() -> bool {
    true
}

fn default_frameless_titlebar() -> bool {
    cfg!(target_os = "windows")
}

impl Default for PrivacyAndSearchSettings {
    fn default() -> Self {
        Self {
            telemetry_enabled: true,
            content_index_enabled: false,
            offline_mode: false,
            excluded_projects: Vec::new(),
            opencode_sse_url: "http://127.0.0.1:4096".to_string(),
            opencode_sse_enabled: false,
            claude_statusline_path: String::new(),
            orb_enabled: true,
            taskbar_enabled: true,
            taskbar_offset_x: 0,
            frameless_titlebar: default_frameless_titlebar(),
            popover_pinned: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub provider: String,
    pub session_id: String,
    pub title: String,
    pub project_title: String,
    pub project_path: String,
    pub session_path: String,
    pub snippet: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchIndexStatus {
    pub enabled: bool,
    pub indexed_sessions: usize,
    #[serde(default)]
    pub failed_sessions: usize,
    #[serde(default)]
    pub title_only_sessions: usize,
    pub db_bytes: u64,
    pub excluded_projects: Vec<String>,
}

pub fn app_data_root() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| std::env::temp_dir())
        .join("PrismDeck")
}

pub fn settings_file_path() -> PathBuf {
    app_data_root().join("privacy-settings.json")
}

pub fn index_db_path() -> PathBuf {
    app_data_root().join("content-index-v1.db")
}

pub fn load_settings() -> PrivacyAndSearchSettings {
    let p = settings_file_path();
    fs::read_to_string(p)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

pub fn save_settings(settings: &PrivacyAndSearchSettings) -> Result<(), String> {
    let root = app_data_root();
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    let _settings_writer = SETTINGS_WRITER.lock().map_err(|e| e.to_string())?;
    let previous = load_settings();
    let policy_changed = previous.content_index_enabled != settings.content_index_enabled
        || previous.excluded_projects != settings.excluded_projects;
    let db = index_db_path();
    let sync = db_sync(&db);
    let update_index = policy_changed || (!settings.content_index_enabled && db.is_file());
    let _index_writer = if update_index {
        sync.generation.fetch_add(1, Ordering::SeqCst);
        let writer = sync.writer.lock().map_err(|e| e.to_string())?;
        if !settings.content_index_enabled {
            clear_existing_index(&db)?;
        } else if db.is_file() {
            purge_excluded_projects(&db, &settings.excluded_projects)?;
        }
        Some(writer)
    } else {
        None
    };
    let path = settings_file_path();
    let pending = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&pending, json).map_err(|e| e.to_string())?;
    fs::rename(&pending, path).map_err(|e| e.to_string())
}

pub fn open_index_db(db_path: &Path) -> Result<Connection, String> {
    if let Some(parent) = db_path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let conn = Connection::open(db_path).map_err(|e| e.to_string())?;
    conn.execute_batch(
        "PRAGMA secure_delete = ON;
        BEGIN;
        CREATE VIRTUAL TABLE IF NOT EXISTS sessions_fts USING fts5(
            provider UNINDEXED,
            session_id UNINDEXED,
            project_title UNINDEXED,
            project_path UNINDEXED,
            session_path UNINDEXED,
            title,
            body
        );
        CREATE TABLE IF NOT EXISTS index_meta (
            key TEXT PRIMARY KEY,
            value INTEGER NOT NULL
        );
        INSERT INTO sessions_fts(sessions_fts, rank) VALUES('secure-delete', 1);
        COMMIT;",
    )
    .map_err(|e| e.to_string())?;
    Ok(conn)
}

pub fn is_project_excluded(project_path: &str, excluded: &[String]) -> bool {
    if excluded.is_empty() {
        return false;
    }
    let norm = normalize_path_cmp(project_path);
    if norm.is_empty() {
        return false;
    }
    excluded.iter().any(|ex| {
        let ex_norm = normalize_path_cmp(ex);
        !ex_norm.is_empty()
            && (norm == ex_norm
                || (ex_norm == "/" && norm.starts_with('/'))
                || norm
                    .strip_prefix(&ex_norm)
                    .is_some_and(|tail| tail.starts_with('/')))
    })
}

fn normalize_path_cmp(p: &str) -> String {
    let mut path = p.trim().replace('\\', "/");
    if path != "/" {
        path.truncate(path.trim_end_matches('/').len());
    }
    #[cfg(windows)]
    path.make_ascii_lowercase();
    path
}

pub fn index_status(db_path: &Path, settings: &PrivacyAndSearchSettings) -> SearchIndexStatus {
    let (count, failed_sessions, title_only_sessions) =
        Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .ok()
            .map(|c| {
                let cnt = c
                    .query_row("SELECT COUNT(*) FROM sessions_fts", [], |r| {
                        r.get::<_, usize>(0)
                    })
                    .unwrap_or(0);
                let meta = |k: &str| {
                    c.query_row("SELECT value FROM index_meta WHERE key = ?1", [k], |r| {
                        r.get::<_, usize>(0)
                    })
                    .unwrap_or(0)
                };
                (cnt, meta("failed_sessions"), meta("title_only_sessions"))
            })
            .unwrap_or((0, 0, 0));
    status_with_counts(
        db_path,
        settings,
        count,
        failed_sessions,
        title_only_sessions,
    )
}

fn status_with_counts(
    db_path: &Path,
    settings: &PrivacyAndSearchSettings,
    indexed_sessions: usize,
    failed_sessions: usize,
    title_only_sessions: usize,
) -> SearchIndexStatus {
    let db_bytes = fs::metadata(db_path).map(|m| m.len()).unwrap_or(0);
    SearchIndexStatus {
        enabled: settings.content_index_enabled,
        indexed_sessions,
        failed_sessions,
        title_only_sessions,
        db_bytes,
        excluded_projects: settings.excluded_projects.clone(),
    }
}

pub fn clear_index(db_path: &Path) -> Result<(), String> {
    let sync = db_sync(db_path);
    sync.generation.fetch_add(1, Ordering::SeqCst);
    let _writer = sync.writer.lock().map_err(|e| e.to_string())?;
    clear_existing_index(db_path)
}

fn clear_existing_index(db_path: &Path) -> Result<(), String> {
    if db_path.is_file() {
        fs::remove_file(db_path).map_err(|e| e.to_string())?;
    }
    Ok(())
}

// Provider, session ID and project path are UNINDEXED. Scan once per batch,
// then delete by rowid after releasing the read cursor on the same transaction.
fn purge_matching(
    conn: &mut Connection,
    select: &str,
    params: impl rusqlite::Params,
    matches: impl Fn(&str) -> bool,
) -> rusqlite::Result<usize> {
    let tx = conn.transaction()?;
    let mut rowids = Vec::new();
    {
        let mut stmt = tx.prepare(select)?;
        let mut rows = stmt.query(params)?;
        while let Some(row) = rows.next()? {
            if matches(row.get_ref(1)?.as_str()?) {
                rowids.push(row.get::<_, i64>(0)?);
            }
        }
    }
    let mut removed = 0;
    if !rowids.is_empty() {
        let mut delete = tx.prepare("DELETE FROM sessions_fts WHERE rowid=?1")?;
        for rowid in rowids {
            removed += delete.execute([rowid])?;
        }
    }
    tx.commit()?;
    Ok(removed)
}

fn purge_excluded_projects(db_path: &Path, exclusions: &[String]) -> Result<(), String> {
    if exclusions.is_empty() {
        return Ok(());
    }
    let mut conn = open_index_db(db_path)?;
    purge_matching(
        &mut conn,
        "SELECT rowid, project_path FROM sessions_fts",
        [],
        |path| is_project_excluded(path, exclusions),
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// Immediately removes deleted sessions from FTS5 so deleted conversations never linger in search results.
pub fn purge_sessions(
    db_path: &Path,
    provider: &str,
    session_ids: &[String],
) -> Result<usize, String> {
    if session_ids.is_empty() {
        return Ok(0);
    }
    let sync = db_sync(db_path);
    sync.generation.fetch_add(1, Ordering::SeqCst);
    let _writer = sync.writer.lock().map_err(|e| e.to_string())?;
    if !db_path.is_file() {
        return Ok(0);
    }
    let mut conn = open_index_db(db_path)?;
    let ids: HashSet<_> = session_ids.iter().map(String::as_str).collect();
    purge_matching(
        &mut conn,
        "SELECT rowid, session_id FROM sessions_fts WHERE provider = ?1",
        [provider],
        |id| ids.contains(id),
    )
    .map_err(|e| e.to_string())
}

const INSERT_DOCUMENT: &str = "INSERT INTO sessions_fts
    (provider, session_id, project_title, project_path, session_path, title, body)
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)";

fn insert_session_document(
    insert: &mut rusqlite::Statement<'_>,
    provider: &str,
    session_id: &str,
    project_title: &str,
    project_path: &str,
    session_path: &str,
    title: &str,
    body: &str,
) -> Result<(), String> {
    insert
        .execute(params![
            provider,
            session_id,
            project_title,
            project_path,
            session_path,
            title,
            body
        ])
        .map_err(|e| e.to_string())?;
    // A reset statement retains its bound text. Release the previous document
    // before the reader allocates the next conversation.
    insert.clear_bindings();
    Ok(())
}

fn join_message_text(messages: Vec<crate::harnesses::NativeMessage>) -> String {
    let mut messages = messages.into_iter();
    let mut body = messages.next().map(|m| m.text).unwrap_or_default();
    body.reserve_exact(messages.as_slice().iter().map(|m| m.text.len() + 1).sum());
    for message in messages {
        body.push('\n');
        body.push_str(&message.text);
    }
    body
}

pub fn rebuild_index(
    db_path: &Path,
    settings: &PrivacyAndSearchSettings,
    custom_homes: &HashMap<String, String>,
) -> Result<SearchIndexStatus, String> {
    let sync = db_sync(db_path);
    let generation = sync.generation.load(Ordering::SeqCst);
    let _writer = sync.writer.lock().map_err(|e| e.to_string())?;
    let check_generation = || {
        if sync.generation.load(Ordering::SeqCst) != generation {
            Err("Index rebuild cancelled because the index changed".to_string())
        } else {
            Ok(())
        }
    };
    check_generation()?;
    if db_path == index_db_path() {
        let current = load_settings();
        if current.content_index_enabled != settings.content_index_enabled
            || current.excluded_projects != settings.excluded_projects
        {
            return Err("Search settings changed before indexing started".into());
        }
    }
    if !settings.content_index_enabled {
        return Ok(index_status(db_path, settings));
    }
    let mut conn = open_index_db(db_path)?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM sessions_fts", [])
        .map_err(|e| e.to_string())?;

    let providers = [
        "dsh",
        "opencode",
        "antigravity",
        "claude-code",
        "codex",
        "gemini-cli",
    ];
    let mut insert = tx.prepare(INSERT_DOCUMENT).map_err(|e| e.to_string())?;
    let mut indexed_sessions = 0usize;
    let mut failed_sessions = 0usize;
    let mut title_only_sessions = 0usize;
    for provider in providers {
        check_generation()?;
        let home = custom_homes.get(provider).map(|s| s.as_str());
        let Ok(catalog) = read_native_catalog(provider, home, "zh") else {
            failed_sessions += 1;
            continue;
        };
        let mut seen = HashSet::new();
        for project in &catalog.projects {
            if is_project_excluded(&project.path, &settings.excluded_projects) {
                continue;
            }
            for session in &project.sessions {
                check_generation()?;
                if !seen.insert((session.id.as_str(), session.path.as_str())) {
                    continue;
                }
                let body = match read_native_messages_for_index(
                    provider,
                    home,
                    &session.id,
                    Some(&session.path),
                ) {
                    Ok(messages) => {
                        let text = join_message_text(messages);
                        if text.trim().is_empty() {
                            title_only_sessions += 1;
                        }
                        text
                    }
                    Err(_) => {
                        failed_sessions += 1;
                        title_only_sessions += 1;
                        String::new()
                    }
                };
                check_generation()?;
                insert_session_document(
                    &mut insert,
                    provider,
                    &session.id,
                    &project.title,
                    &project.path,
                    &session.path,
                    &session.title,
                    &body,
                )?;
                indexed_sessions += 1;
            }
        }
    }
    drop(insert);
    tx.execute(
        "INSERT OR REPLACE INTO index_meta(key, value) VALUES ('failed_sessions', ?1), ('title_only_sessions', ?2)",
        params![failed_sessions, title_only_sessions],
    )
    .map_err(|e| e.to_string())?;
    check_generation()?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(status_with_counts(
        db_path,
        settings,
        indexed_sessions,
        failed_sessions,
        title_only_sessions,
    ))
}

pub fn search_index(
    db_path: &Path,
    settings: &PrivacyAndSearchSettings,
    query: &str,
    limit: usize,
) -> Result<Vec<SearchHit>, String> {
    if !settings.content_index_enabled {
        return Ok(Vec::new());
    }
    let trimmed = query.trim();
    if trimmed.is_empty() || limit == 0 || !db_path.is_file() {
        return Ok(Vec::new());
    }
    let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| e.to_string())?;
    // Escape FTS5 syntax cleanly using phrase quoting per token
    let fts_query = trimmed
        .split_whitespace()
        .map(|w| format!("\"{}\"", w.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" AND ");

    let mut stmt = conn
        .prepare(
            "SELECT provider, session_id, title, project_title, project_path, session_path,
                    snippet(sessions_fts, 6, '[', ']', '…', 20)
             FROM sessions_fts
             WHERE sessions_fts MATCH ?1
             ORDER BY rank LIMIT ?2",
        )
        .map_err(|e| e.to_string())?;

    // Exclusions are applied by normalized path, so a hidden high-ranking
    // document must never consume one of the user's visible result slots.
    let sql_limit = if settings.excluded_projects.is_empty() {
        i64::try_from(limit).unwrap_or(i64::MAX)
    } else {
        -1
    };
    let rows = stmt
        .query_map(params![fts_query, sql_limit], |r| {
            let project_path = r.get_ref(4)?.as_str()?;
            if is_project_excluded(project_path, &settings.excluded_projects) {
                return Ok(None);
            }
            Ok(Some(SearchHit {
                provider: r.get(0)?,
                session_id: r.get(1)?,
                title: r.get(2)?,
                project_title: r.get(3)?,
                project_path: project_path.to_owned(),
                session_path: r.get(5)?,
                snippet: r.get(6)?,
            }))
        })
        .map_err(|e| e.to_string())?;
    rows.filter_map(Result::transpose)
        .take(limit)
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry::now_ms;

    #[test]
    #[ignore = "synthetic FTS bulk purge benchmark"]
    fn benchmark_bulk_purge() {
        let dir = std::env::temp_dir().join(format!("prism-fts-bench-{}", now_ms()));
        let db = dir.join("fts.db");
        let mut conn = open_index_db(&db).unwrap();
        let body = "indexed words ".repeat(1500);
        let ids: Vec<_> = (0..120).map(|i| format!("s-{i}")).collect();
        let tx = conn.transaction().unwrap();
        let mut insert = tx.prepare(INSERT_DOCUMENT).unwrap();
        for i in 0..1200 {
            insert_session_document(
                &mut insert,
                "codex",
                &format!("s-{i}"),
                "p",
                "/p",
                "/s",
                "title",
                &body,
            )
            .unwrap();
        }
        drop(insert);
        tx.commit().unwrap();
        drop(conn);
        let start = std::time::Instant::now();
        assert_eq!(purge_sessions(&db, "codex", &ids).unwrap(), ids.len());
        eprintln!("bulk purge {:?}", start.elapsed());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bulk_purge_removes_all_matching_paths_only_for_the_selected_provider() {
        let dir = std::env::temp_dir().join(format!("prism-fts-ids-{}", now_ms()));
        let db = dir.join("fts.db");
        {
            let conn = open_index_db(&db).unwrap();
            let mut insert = conn.prepare(INSERT_DOCUMENT).unwrap();
            for (provider, id, path) in [
                ("codex", "shared", "a"),
                ("codex", "shared", "b"),
                ("codex", "shared-2", "c"),
                ("codex", "独立'id", "d"),
                ("claude-code", "shared", "e"),
            ] {
                insert_session_document(
                    &mut insert,
                    provider,
                    id,
                    "p",
                    "/p",
                    path,
                    "title",
                    "sharedtoken",
                )
                .unwrap();
            }
        }
        let ids = [
            "shared".into(),
            "shared".into(),
            "独立'id".into(),
            "absent".into(),
        ];
        assert_eq!(purge_sessions(&db, "codex", &ids).unwrap(), 3);
        assert_eq!(purge_sessions(&db, "codex", &ids).unwrap(), 0);
        let settings = PrivacyAndSearchSettings {
            content_index_enabled: true,
            ..Default::default()
        };
        let hits = search_index(&db, &settings, "sharedtoken", 10).unwrap();
        let paths: HashSet<_> = hits.iter().map(|h| h.session_path.as_str()).collect();
        assert_eq!(paths, HashSet::from(["c", "e"]));
        assert_eq!(
            search_index(&db, &settings, "sharedtoken", 1)
                .unwrap()
                .len(),
            1
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn opt_in_search_respects_exclusions_and_purges_deleted_sessions() {
        let dir = std::env::temp_dir().join(format!("prism-fts-test-{}", now_ms()));
        let db = dir.join("fts.db");
        assert_eq!(
            index_status(&db, &PrivacyAndSearchSettings::default()).indexed_sessions,
            0
        );
        assert!(!db.exists());
        let conn = open_index_db(&db).unwrap();
        let mut insert = conn.prepare(INSERT_DOCUMENT).unwrap();
        insert_session_document(
            &mut insert,
            "antigravity",
            "s-keep",
            "KeepProj",
            "/work/keep",
            "/tmp/keep.jsonl",
            "Liquid Glass Spec",
            "We tested opencode live token throughput here.",
        )
        .unwrap();
        insert_session_document(
            &mut insert,
            "antigravity",
            "s-secret",
            "SecretProj",
            "/work/secret",
            "/tmp/secret.jsonl",
            "Private Notes",
            "We tested opencode token keys in secret repo.",
        )
        .unwrap();
        drop(insert);
        drop(conn);

        // Disabled by default -> zero hits
        let disabled = PrivacyAndSearchSettings::default();
        assert!(!disabled.content_index_enabled);
        assert!(search_index(&db, &disabled, "opencode", 10)
            .unwrap()
            .is_empty());

        // Enabled + exclude /work/secret -> only s-keep returned
        let enabled = PrivacyAndSearchSettings {
            content_index_enabled: true,
            excluded_projects: vec!["/work/secret".to_string()],
            ..Default::default()
        };
        let hits = search_index(&db, &enabled, "opencode", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].session_id, "s-keep");
        assert_eq!(
            search_index(&db, &enabled, "opencode", 1).unwrap()[0].session_id,
            "s-keep"
        );
        purge_excluded_projects(&db, &enabled.excluded_projects).unwrap();
        let all = PrivacyAndSearchSettings {
            content_index_enabled: true,
            ..Default::default()
        };
        assert_eq!(search_index(&db, &all, "opencode", 10).unwrap().len(), 1);

        // Deleting s-keep immediately purges it from FTS5 search results
        let removed = purge_sessions(&db, "antigravity", &["s-keep".to_string()]).unwrap();
        assert_eq!(removed, 1);
        assert!(search_index(&db, &enabled, "opencode", 10)
            .unwrap()
            .is_empty());

        // Clearing wipes everything
        clear_index(&db).unwrap();
        assert_eq!(index_status(&db, &enabled).indexed_sessions, 0);
        assert!(!db.exists());
        assert!(search_index(&db, &enabled, "opencode", 10)
            .unwrap()
            .is_empty());
        assert!(!db.exists());

        let homes: HashMap<_, _> = [
            "dsh",
            "opencode",
            "antigravity",
            "claude-code",
            "codex",
            "gemini-cli",
        ]
        .into_iter()
        .map(|id| (id.to_owned(), dir.join(id).to_string_lossy().into_owned()))
        .collect();
        let chats = dir.join("gemini-cli/test/chats");
        fs::create_dir_all(&chats).unwrap();
        for idx in 0..26 {
            let mut messages =
                vec![serde_json::json!({"type":"user", "content":"old content"}); 24];
            messages.push(serde_json::json!({"type":"gemini", "content":"lastpagekeyword"}));
            let data = serde_json::json!({"sessionId":format!("test-{idx}"), "messages":messages});
            fs::write(chats.join(format!("{idx}.json")), data.to_string()).unwrap();
        }
        for _ in 0..2 {
            assert_eq!(
                rebuild_index(&db, &all, &homes).unwrap().indexed_sessions,
                26
            );
            assert_eq!(
                search_index(&db, &all, "lastpagekeyword", 30)
                    .unwrap()
                    .len(),
                26
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn indexes_keywords_beyond_100k_chars_claude_subagents_and_reports_title_only() {
        let dir = std::env::temp_dir().join(format!(
            "prism-fts-deep-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let db = dir.join("fts.db");
        let homes: HashMap<_, _> = [
            "dsh",
            "opencode",
            "antigravity",
            "claude-code",
            "codex",
            "gemini-cli",
        ]
        .into_iter()
        .map(|id| (id.to_owned(), dir.join(id).to_string_lossy().into_owned()))
        .collect();

        // 1. Claude main session with unique keyword AFTER 100,050 chars + 2 subagents sharing sessionId
        let claude_proj = dir.join("claude-code/projects/-demo");
        let claude_subs = claude_proj.join("shared-s/subagents");
        fs::create_dir_all(&claude_subs).unwrap();
        let long_body = format!("{} BEYOND_HUNDRED_K_MARKER", "x".repeat(100_050));
        let main_line = serde_json::json!({
            "type": "assistant",
            "sessionId": "shared-s",
            "cwd": "/work/demo",
            "message": { "content": long_body }
        });
        fs::write(claude_proj.join("shared-s.jsonl"), format!("{main_line}\n")).unwrap();
        fs::write(
            claude_subs.join("agent-a.jsonl"),
            "{\"type\":\"user\",\"sessionId\":\"shared-s\",\"isSidechain\":true,\"cwd\":\"/work/demo\",\"message\":{\"content\":\"SUBAGENT_ALPHA_TOKEN\"}}\n",
        )
        .unwrap();
        fs::write(
            claude_subs.join("agent-b.jsonl"),
            "{\"type\":\"user\",\"sessionId\":\"shared-s\",\"isSidechain\":true,\"cwd\":\"/work/demo\",\"message\":{\"content\":\"SUBAGENT_BETA_TOKEN\"}}\n",
        )
        .unwrap();

        // 2. Empty-body Gemini session -> counted as title_only_sessions
        let gem_chats = dir.join("gemini-cli/emptyproj/chats");
        fs::create_dir_all(&gem_chats).unwrap();
        fs::write(
            gem_chats.join("empty.json"),
            "{\"sessionId\":\"gem-empty\",\"messages\":[]}",
        )
        .unwrap();

        let all = PrivacyAndSearchSettings {
            content_index_enabled: true,
            ..Default::default()
        };
        let status = rebuild_index(&db, &all, &homes).unwrap();
        assert_eq!(status.indexed_sessions, 4);
        assert!(status.title_only_sessions >= 1);

        let deep_hits = search_index(&db, &all, "BEYOND_HUNDRED_K_MARKER", 10).unwrap();
        assert_eq!(deep_hits.len(), 1);
        assert_eq!(deep_hits[0].session_id, "shared-s");

        let alpha = search_index(&db, &all, "SUBAGENT_ALPHA_TOKEN", 10).unwrap();
        assert_eq!(alpha.len(), 1);
        assert_eq!(alpha[0].session_id, "shared-s::subagent::agent-a");

        let beta = search_index(&db, &all, "SUBAGENT_BETA_TOKEN", 10).unwrap();
        assert_eq!(beta.len(), 1);
        assert_eq!(beta[0].session_id, "shared-s::subagent::agent-b");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parallel_rebuilds_and_clears_on_independent_databases_never_cancel_each_other() {
        let dir = std::env::temp_dir().join(format!(
            "prism-fts-parallel-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let make_homes = |tag: &str| {
            let base = dir.join(tag);
            let chats = base.join("gemini-cli/p/chats");
            fs::create_dir_all(&chats).unwrap();
            for i in 0..8 {
                let doc = serde_json::json!({
                    "sessionId": format!("{tag}-{i}"),
                    "messages": [{ "type": "user", "content": format!("parallel marker {tag} {i}") }]
                });
                fs::write(chats.join(format!("session-{i}.json")), doc.to_string()).unwrap();
            }
            let homes: HashMap<_, _> = [
                "dsh",
                "opencode",
                "antigravity",
                "claude-code",
                "codex",
                "gemini-cli",
            ]
            .into_iter()
            .map(|id| (id.to_owned(), base.join(id).to_string_lossy().into_owned()))
            .collect();
            (base.join("fts.db"), homes)
        };

        let (db_a, homes_a) = make_homes("alpha");
        let (db_b, homes_b) = make_homes("beta");
        let enabled = PrivacyAndSearchSettings {
            content_index_enabled: true,
            ..Default::default()
        };
        let enabled_b = enabled.clone();

        let t1 = std::thread::spawn(move || {
            for _ in 0..4 {
                let status = rebuild_index(&db_a, &enabled, &homes_a).unwrap();
                assert_eq!(status.indexed_sessions, 8);
            }
        });
        let t2 = std::thread::spawn(move || {
            for _ in 0..4 {
                let status = rebuild_index(&db_b, &enabled_b, &homes_b).unwrap();
                assert_eq!(status.indexed_sessions, 8);
                let _ = purge_sessions(&db_b, "gemini-cli", &["beta-0".into()]).unwrap();
                clear_index(&db_b).unwrap();
            }
        });

        t1.join().unwrap();
        t2.join().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }
}
