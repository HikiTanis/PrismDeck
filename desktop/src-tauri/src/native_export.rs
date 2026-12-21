use crate::{harnesses, OperationRequest};
use rusqlite::{types::ValueRef, Connection};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};
use zip::{write::SimpleFileOptions, ZipWriter};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Unified limits shared identically between `export` and `import` so EVERY package
/// produced by PrismDeck is guaranteed to pass same-version inspection & restore.
const MAX_FILE_ENTRY_BYTES: u64 = 1024 * 1024 * 1024; // 1 GiB per file-based session (streamed in O(1) RAM)
const MAX_FILE_PACKAGE_BYTES: u64 = 4 * 1024 * 1024 * 1024; // 4 GiB total file-based package
const MAX_OPENCODE_ENTRY_BYTES: u64 = 256 * 1024 * 1024; // 256 MiB per OpenCode JSON dump
const MAX_OPENCODE_PACKAGE_BYTES: u64 = 1024 * 1024 * 1024; // 1 GiB total OpenCode package
const MAX_SINGLE_JSONL_LINE_BYTES: usize = 64 * 1024 * 1024; // 64 MiB per JSONL line
const MAX_PACKAGE_SESSIONS: usize = 10_000;
const MAX_MANIFEST_BYTES: usize = 8 * 1024 * 1024; // 8 MiB manifest ceiling shared identically by export & import

struct BoundedWriter<W> {
    inner: W,
    written: u64,
    limit: u64,
}

impl<W: Write> Write for BoundedWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.written.saturating_add(buf.len() as u64) > self.limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "导出会话超过单条或整包体积上限",
            ));
        }
        let n = self.inner.write(buf)?;
        self.written += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

struct HashingReader<R> {
    inner: R,
    hash: Sha256,
    read: u64,
    limit: u64,
}

impl<R: Read> HashingReader<R> {
    fn new(inner: R, limit: u64) -> Self {
        Self {
            inner,
            hash: Sha256::new(),
            read: 0,
            limit,
        }
    }
    fn finish(self) -> (u64, String) {
        (self.read, format!("{:x}", self.hash.finalize()))
    }
}

impl<R: Read> Read for HashingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.read = self.read.saturating_add(n as u64);
            if self.read > self.limit {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Restore package exceeds size limit",
                ));
            }
            self.hash.update(&buf[..n]);
        }
        Ok(n)
    }
}

fn sha256_file(path: &Path) -> Result<(u64, String)> {
    let mut input = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = [0u8; 65536];
    let mut total = 0u64;
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        hash.update(&buf[..n]);
    }
    Ok((total, format!("{:x}", hash.finalize())))
}

/// Extract the expected raw `sessionId` stored inside a Claude Code JSONL file.
/// Claude subagents carry canonical IDs of the form `<parent_session_id>::subagent::<file_stem>`.
pub(crate) fn claude_raw_session_id(canonical_id: &str) -> &str {
    canonical_id
        .split_once("::subagent::")
        .map(|(parent, _)| parent)
        .unwrap_or(canonical_id)
}

pub(crate) fn rows(conn: &Connection, sql: &str, key: &str) -> Result<Vec<Value>> {
    let mut stmt = conn.prepare_cached(sql)?;
    let names: Vec<_> = stmt.column_names().into_iter().map(str::to_owned).collect();
    let mut rows = stmt.query([key])?;
    let mut values = Vec::new();
    while let Some(row) = rows.next()? {
        let mut object = Map::new();
        for (index, name) in names.iter().enumerate() {
            let v = match row.get_ref(index)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(i) => i.into(),
                ValueRef::Real(n) => json!(n),
                ValueRef::Text(t) => std::str::from_utf8(t)?.into(),
                ValueRef::Blob(_) => {
                    return Err("Unsupported binary field in OpenCode session".into())
                }
            };
            object.insert(name.clone(), v);
        }
        values.push(object.into());
    }
    Ok(values)
}

pub(crate) fn opencode_dump(conn: &Connection, id: &str) -> Result<Value> {
    let session = rows(conn, "SELECT * FROM session WHERE id=?1", id)?
        .pop()
        .ok_or("OpenCode session disappeared")?;
    let project = rows(
        conn,
        "SELECT * FROM project WHERE id=?1",
        session["project_id"].as_str().unwrap_or(""),
    )?;
    // Move the rows directly into the dump. Serializing through json! would
    // clone the complete message and part arrays, including long transcripts.
    let mut dump = Value::Object(Map::new());
    dump["session"] = session;
    dump["project"] = project.into();
    dump["messages"] = rows(conn, "SELECT * FROM message WHERE session_id=?1 ORDER BY time_created,id", id)?.into();
    dump["parts"] = rows(conn, "SELECT * FROM part WHERE session_id=?1 ORDER BY time_created,id", id)?.into();
    for table in ["session_message", "todo"] {
        let exists: bool = conn.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)"
        )?.query_row([table], |r| r.get(0))?;
        if exists {
            dump[table] = rows(
                conn,
                &format!("SELECT * FROM {table} WHERE session_id=?1"),
                id,
            )?
            .into();
        }
    }
    Ok(dump)
}

fn package(req: &OperationRequest, file: &mut File) -> Result<(usize, usize)> {
    if req.include_files {
        return Err("该来源支持导出原始会话记录，请选择「仅对话」。".into());
    }
    let provider = req.provider.as_str();
    let catalog = harnesses::read_native_catalog(provider, req.home.as_deref(), &req.language)?;
    let root = Path::new(&catalog.home).canonicalize()?;
    let requested_ids = req
        .ids
        .clone()
        .unwrap_or_default()
        .into_iter()
        .collect::<HashSet<_>>();
    let projects = req
        .project_ids
        .clone()
        .unwrap_or_default()
        .into_iter()
        .collect::<HashSet<_>>();

    let snap = if provider == "opencode" {
        Some(harnesses::open_sqlite_readonly_snapshot(
            &root.join("opencode.db"),
        )?)
    } else {
        None
    };

    // Flatten catalog sessions with project metadata so we can consistently expand parent->descendant trees
    // identically to delete preview for both OpenCode and Claude Code!
    let mut flat: Vec<(harnesses::NativeSession, String, String, String)> = Vec::new();
    for project in catalog.projects {
        for session in project.sessions {
            flat.push((
                session,
                project.id.clone(),
                project.path.clone(),
                project.title.clone(),
            ));
        }
    }

    let include_descendants = req.include_descendants.unwrap_or(true);
    let mut selected_indices: Vec<usize> = Vec::new();
    if let Some(snap) = &snap {
        // OpenCode: expand selected parents to their full recursive descendant family tree (ordered parent-before-child)
        // using the EXACT SAME helper as opencode_store::selected() when include_descendants is true!
        let mut seed_ids: Vec<String> = Vec::new();
        let mut seed_seen = HashSet::new();
        let mut index_by_id: HashMap<String, usize> = HashMap::new();
        for (i, (session, proj_id, _, _)) in flat.iter().enumerate() {
            index_by_id.insert(session.id.clone(), i);
            if (requested_ids.contains(&session.id)
                || (projects.contains(proj_id) && !session.subagent))
                && seed_seen.insert(session.id.clone())
            {
                seed_ids.push(session.id.clone());
            }
        }
        if seed_ids.is_empty() || !requested_ids.is_subset(&seed_seen) {
            return Err("选择的会话已变化，请刷新。".into());
        }
        let expanded = if include_descendants {
            crate::opencode_store::expand_family_ids(&snap.conn, &seed_ids)?
        } else {
            seed_ids
        };
        for sid in expanded {
            if let Some(&idx) = index_by_id.get(&sid) {
                selected_indices.push(idx);
            } else {
                // Descendant exists in SQLite even if catalog skipped it; synthesize minimal metadata.
                let title: String = snap
                    .conn
                    .query_row("SELECT COALESCE(title, id) FROM session WHERE id=?1", [&sid], |r| r.get(0))
                    .unwrap_or_else(|_| sid.clone());
                let parent_id: Option<String> = snap
                    .conn
                    .query_row("SELECT parent_id FROM session WHERE id=?1", [&sid], |r| r.get(0))
                    .ok()
                    .flatten();
                let dir: String = snap
                    .conn
                    .query_row("SELECT COALESCE(directory, '') FROM session WHERE id=?1", [&sid], |r| r.get(0))
                    .unwrap_or_default();
                let proj_title = harnesses::project_title_from_path(&dir);
                let idx = flat.len();
                flat.push((
                    harnesses::NativeSession {
                        id: sid,
                        title,
                        path: root.join("opencode.db").to_string_lossy().into_owned(),
                        archived: false,
                        subagent: parent_id.is_some(),
                        parent_id,
                        parent_title: None,
                        updated: String::new(),
                        bytes: 0,
                        source: "OpenCode".into(),
                        compressed: false,
                        workspace_roots: Vec::new(),
                    },
                    dir.clone(),
                    dir,
                    proj_title,
                ));
                selected_indices.push(idx);
            }
        }
    } else {
        // Claude Code & Gemini CLI: match native_trash.rs parent->subagents expansion when include_descendants is true!
        let parent_subagent_dirs: HashSet<PathBuf> = if provider == "claude-code" && include_descendants {
            flat.iter()
                .filter(|(s, proj_id, _, _)| {
                    !s.subagent && (requested_ids.contains(&s.id) || projects.contains(proj_id))
                })
                .filter_map(|(s, _, _, _)| {
                    let p = Path::new(&s.path);
                    Some(p.parent()?.join(p.file_stem()?).join("subagents"))
                })
                .collect()
        } else {
            HashSet::new()
        };
        for (i, (session, proj_id, _, _)) in flat.iter().enumerate() {
            let p = Path::new(&session.path);
            if requested_ids.contains(&session.id)
                || (projects.contains(proj_id) && !session.subagent)
                || (!parent_subagent_dirs.is_empty()
                    && p.ancestors().any(|dir| parent_subagent_dirs.contains(dir)))
            {
                selected_indices.push(i);
            }
        }
    }

    if selected_indices.len() > MAX_PACKAGE_SESSIONS {
        return Err(format!(
            "单次备份最多支持 {MAX_PACKAGE_SESSIONS} 条会话（当前包含 {} 条），请分批备份。",
            selected_indices.len()
        )
        .into());
    }

    let mut seen = HashSet::new();
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut manifest = Vec::new();
    let mut total_exported_bytes = 0u64;
    let mut subagent_count = 0usize;

    for idx in selected_indices {
        let (session, _, project_path, project_title) = &flat[idx];
        let (relative, entry) = if let Some(snap) = &snap {
            let name = format!("sessions/{}.json", manifest.len());
            zip.start_file(&name, options)?;
            let remaining = MAX_OPENCODE_PACKAGE_BYTES.saturating_sub(total_exported_bytes);
            let entry_limit = MAX_OPENCODE_ENTRY_BYTES.min(remaining);
            let dump = opencode_dump(&snap.conn, &session.id)?;
            let mut bounded = BoundedWriter {
                inner: &mut zip,
                written: 0,
                limit: entry_limit,
            };
            let mut writer = io::BufWriter::new(&mut bounded);
            serde_json::to_writer(&mut writer, &dump)?;
            writer.into_inner().map_err(|e| e.into_error())?;
            total_exported_bytes = total_exported_bytes.saturating_add(bounded.written);
            (None, name)
        } else {
            let path = PathBuf::from(&session.path).canonicalize()?;
            let rel = path.strip_prefix(&root)?.to_path_buf();
            // Enforce identical path layout & size limits BEFORE publishing an archive!
            restore_path(provider, &rel.to_string_lossy())?;
            let mut input = File::open(&path)?;
            let before = input.metadata()?;
            if before.len() > MAX_FILE_ENTRY_BYTES
                || total_exported_bytes.saturating_add(before.len()) > MAX_FILE_PACKAGE_BYTES
            {
                return Err(format!(
                    "导出会话超过体积上限（单条上限 {} MiB，整包上限 {} MiB）：{}",
                    MAX_FILE_ENTRY_BYTES / (1024 * 1024),
                    MAX_FILE_PACKAGE_BYTES / (1024 * 1024),
                    rel.display()
                )
                .into());
            }
            let ext = rel
                .extension()
                .and_then(|e| e.to_str())
                .filter(|e| matches!(*e, "json" | "jsonl"))
                .unwrap_or(if provider == "gemini-cli" { "json" } else { "jsonl" });
            let entry_limit = MAX_FILE_ENTRY_BYTES
                .min(MAX_FILE_PACKAGE_BYTES.saturating_sub(total_exported_bytes));
            let rel_stem = rel.file_stem().and_then(|s| s.to_str());
            // Run the EXACT SAME stream validator as import() BEFORE publishing the archive so
            // an exported package is guaranteed to be restorable on the same version!
            let (validated_len, validated_sha256) = validate_and_hash_stream(
                provider,
                &session.id,
                ext,
                rel_stem,
                &mut input,
                before.len(),
                entry_limit,
            )?;
            input.seek(SeekFrom::Start(0))?;
            let name = format!("sessions/{}.{ext}", manifest.len());
            zip.start_file(&name, options)?;
            let mut hashing_copy = HashingReader::new(&mut input, entry_limit);
            let mut bounded = BoundedWriter {
                inner: &mut zip,
                written: 0,
                limit: entry_limit,
            };
            let copied = io::copy(&mut hashing_copy, &mut bounded)?;
            let (read_bytes, copied_sha256) = hashing_copy.finish();
            let after = fs::metadata(&path)?;
            if copied != validated_len
                || read_bytes != validated_len
                || copied_sha256 != validated_sha256
                || copied != before.len()
                || copied != after.len()
                || before.modified()? != after.modified()?
            {
                return Err("会话在导出时发生变化，请重试。".into());
            }
            total_exported_bytes = total_exported_bytes.saturating_add(copied);
            (Some(rel), name)
        };
        if session.subagent {
            subagent_count += 1;
        }
        seen.insert(session.id.clone());
        manifest.push(json!({
            "entry": entry,
            "relative": relative,
            "id": session.id,
            "title": session.title,
            "parentId": session.parent_id,
            "subagent": session.subagent,
            "project": project_path,
            "projectTitle": project_title
        }));
    }

    if manifest.is_empty() || !requested_ids.is_subset(&seen) {
        return Err("选择的会话已变化，请刷新。".into());
    }
    if manifest.len() > MAX_PACKAGE_SESSIONS {
        return Err(format!(
            "单次备份最多支持 {MAX_PACKAGE_SESSIONS} 条会话（当前包含 {} 条），请分批备份。",
            manifest.len()
        )
        .into());
    }
    let manifest_bytes = serde_json::to_vec(
        &json!({"format":"prismdeck-session-export","version":1,"provider":provider,"sessions":manifest}),
    )?;
    if manifest_bytes.len() > MAX_MANIFEST_BYTES {
        return Err(format!(
            "备份清单体积超过上限（{} MiB），请减少单次备份条数后分批备份。",
            MAX_MANIFEST_BYTES / (1024 * 1024)
        )
        .into());
    }
    zip.start_file("manifest.json", options)?;
    zip.write_all(&manifest_bytes)?;
    zip.finish()?.sync_all()?;
    Ok((manifest.len(), subagent_count))
}

pub(crate) fn export(req: &OperationRequest) -> Result<Value> {
    let output = Path::new(req.output.as_deref().ok_or("请选择导出位置")?);
    let suffix = format!("{}chat", req.provider.as_str());
    if !output.is_absolute() || output.extension().and_then(|s| s.to_str()) != Some(&suffix) {
        return Err(format!("请选择 .{suffix} 文件").into());
    }
    let tmp = output.with_extension(format!("{suffix}.{}.partial", std::process::id()));
    let mut file = File::options().write(true).create_new(true).open(&tmp)?;
    let result = (|| {
        let (count, subagents) = package(req, &mut file)?;
        file.flush()?;
        drop(file);
        // Publish only complete packages and never replace a file chosen by another writer.
        fs::hard_link(&tmp, output)?;
        let message = if subagents > 0 {
            format!("已导出 {count} 条原始会话记录（含 {subagents} 条子会话）。")
        } else {
            format!("已导出 {count} 条原始会话记录。")
        };
        Ok(json!({"count":count,"subagentCount":subagents,"message":message}))
    })();
    let _ = fs::remove_file(&tmp);
    result
}

fn component_ok(s: &str) -> bool {
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    !s.is_empty()
        && !s.starts_with('.')
        && !s.ends_with(['.', ' '])
        && !s
            .chars()
            .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
        && !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !(stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit())
}

pub(crate) fn restore_path(provider: &str, relative: &str) -> Result<PathBuf> {
    let relative = relative.replace('\\', "/");
    let fields: Vec<_> = relative.split('/').collect();
    if !fields.iter().all(|s| component_ok(s)) {
        return Err("Invalid session path in package".into());
    }
    let valid = match (provider, fields.as_slice()) {
        ("gemini-cli", [_, "chats", file]) => {
            file.starts_with("session-") && (file.ends_with(".json") || file.ends_with(".jsonl"))
        }
        ("claude-code", ["projects", _, file]) => file.ends_with(".jsonl"),
        ("claude-code", ["projects", _, _, "subagents", file]) => {
            file.starts_with("agent-") && file.ends_with(".jsonl")
        }
        _ => false,
    };
    if !valid {
        return Err("Unsupported native session layout".into());
    }
    Ok(fields.iter().collect())
}

/// Stream-validates a ZIP or local session stream in constant O(1) memory while computing its exact byte size & SHA-256.
/// Shared identically by both `export` and `import` so no un-restorable package is ever reported as a successful backup.
fn validate_and_hash_stream<R: Read>(
    provider: &str,
    id: &str,
    ext: &str,
    rel_stem: Option<&str>,
    reader: R,
    expected_size: u64,
    limit: u64,
) -> Result<(u64, String)> {
    let mut hashing = HashingReader::new(reader, limit);
    if provider == "gemini-cli" && ext == "json" {
        let value: Value = serde_json::from_reader(&mut hashing).map_err(|err| {
            format!("Gemini 会话 JSON 无效或可能正在写入中（{err}），请待写入完成后重试。")
        })?;
        if !value["messages"].is_array() {
            return Err("Gemini session header mismatch".into());
        }
        let explicit_id = value["sessionId"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let id_ok = match explicit_id {
            Some(sid) => sid == id,
            // Consistent with read_gemini_cli_catalog(): legacy Gemini JSON without explicit sessionId derives ID from file stem.
            None => rel_stem == Some(id),
        };
        if !id_ok {
            return Err("Gemini session header mismatch".into());
        }
        // Drain any trailing whitespace so exact byte length & SHA-256 cover the entire entry.
        let mut tail = [0u8; 4096];
        loop {
            let n = hashing.read(&mut tail)?;
            if n == 0 {
                break;
            }
            if !tail[..n].iter().all(u8::is_ascii_whitespace) {
                return Err("Unexpected trailing data in Gemini JSON".into());
            }
        }
        let (size, digest) = hashing.finish();
        if size != expected_size {
            return Err("Invalid entry size".into());
        }
        return Ok((size, digest));
    }

    // Stream JSONL line-by-line (supports both Claude Code .jsonl and Gemini CLI .jsonl with $set patches).
    let expected_raw_id = if provider == "claude-code" {
        claude_raw_session_id(id)
    } else {
        id
    };
    let mut buf_reader = BufReader::new(hashing);
    let mut line = Vec::new();
    let mut found_id = false;
    let mut valid_records = 0usize;
    loop {
        line.clear();
        let n = (&mut buf_reader)
            .take(MAX_SINGLE_JSONL_LINE_BYTES as u64 + 1)
            .read_until(b'\n', &mut line)?;
        if n == 0 {
            break;
        }
        if line.len() > MAX_SINGLE_JSONL_LINE_BYTES {
            return Err("Single JSONL line exceeds safe limit".into());
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let row: Value = match serde_json::from_slice(&line) {
            Ok(v) => v,
            Err(err) => {
                if !line.ends_with(b"\n") {
                    return Err(format!(
                        "会话可能正在写入中（末尾 JSONL 记录不完整：{err}），请待客户端输出完成后重试。"
                    )
                    .into());
                }
                return Err(format!("会话日志包含无效 JSONL 记录（{err}），无法安全备份或还原。").into());
            }
        };
        valid_records += 1;
        let sid = row["sessionId"]
            .as_str()
            .or_else(|| row.pointer("/$set/sessionId").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(s) = sid {
            if s != expected_raw_id {
                return Err(if provider == "gemini-cli" {
                    "Gemini session ID conflict".into()
                } else {
                    "Claude session ID conflict".into()
                });
            }
            found_id = true;
        }
    }
    let stem_fallback_ok = valid_records > 0 && rel_stem == Some(expected_raw_id);
    if !found_id && !stem_fallback_ok {
        return Err(if provider == "gemini-cli" {
            "Missing Gemini session ID".into()
        } else {
            "Missing Claude session ID".into()
        });
    }
    let (size, digest) = buf_reader.into_inner().finish();
    if size != expected_size {
        return Err("Invalid entry size".into());
    }
    Ok((size, digest))
}

pub(crate) fn import(req: &OperationRequest) -> Result<Value> {
    use crate::Operation;
    let provider = req.provider.as_str();
    let path = Path::new(req.package.as_deref().ok_or("Missing package")?);
    let f = File::open(path)?;
    let bytes = f.metadata()?.len();
    let mut archive = zip::ZipArchive::new(f)?;
    let mut manifest = Vec::new();
    archive
        .by_name("manifest.json")?
        .take(MAX_MANIFEST_BYTES as u64 + 1)
        .read_to_end(&mut manifest)?;
    if manifest.len() > MAX_MANIFEST_BYTES {
        return Err("Package manifest exceeds limit".into());
    }
    let info: Value = serde_json::from_slice(&manifest)?;
    if info["format"] != "prismdeck-session-export"
        || info["version"] != 1
        || info["provider"] != provider
    {
        return Err("Package format or provider mismatch".into());
    }
    let records = info["sessions"]
        .as_array()
        .filter(|v| !v.is_empty() && v.len() <= MAX_PACKAGE_SESSIONS)
        .ok_or("Invalid package sessions")?;
    if matches!(req.action, Operation::PackageInfo) {
        let mut projects = std::collections::BTreeMap::new();
        for rec in records {
            let p = rec["project"].as_str().unwrap_or("");
            projects.insert(p, json!({"path":p,"title":rec["projectTitle"]}));
        }
        let sub = records.iter().filter(|rec| rec["subagent"] == true).count();
        return Ok(
            json!({"projects":projects.into_values().collect::<Vec<_>>(),"bytes":bytes,"created":"","mainCount":records.len()-sub,
            "subagentCount":sub,"hasFiles":false,"fileCount":0,"fileBytes":0,"suggestedTarget":"","raw":false}),
        );
    }
    if req.map || req.restore_files || req.mode.as_deref() == Some("copy") {
        return Err("此格式保留原始会话编号及项目归属".into());
    }
    let home = req
        .home
        .as_ref()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| harnesses::default_home_for(provider));
    if provider == "opencode" {
        let mut dumps = Vec::new();
        let mut remaining = MAX_OPENCODE_PACKAGE_BYTES;
        for (idx, rec) in records.iter().enumerate() {
            let name = format!("sessions/{idx}.json");
            if rec["entry"] != name {
                return Err("Invalid session package entry".into());
            }
            let entry = archive.by_name(&name)?;
            let size = entry.size();
            if size > remaining || size > MAX_OPENCODE_ENTRY_BYTES {
                return Err("Session package exceeds limit".into());
            }
            let mut data = Vec::new();
            entry.take(size + 1).read_to_end(&mut data)?;
            if data.len() as u64 != size {
                return Err("Invalid entry size".into());
            }
            remaining -= size;
            let dump: Value = serde_json::from_slice(&data)?;
            if dump["session"]["id"] != rec["id"] {
                return Err("Session identity mismatch".into());
            }
            dumps.push(dump);
        }
        return crate::opencode_store::import(&home, &dumps, matches!(req.action, Operation::Import));
    }
    let root = home.canonicalize()?;
    let mut gemini_aliases = if provider == "gemini-cli" {
        crate::gemini_projects::GeminiProjects::read(&home)?
    } else {
        Default::default()
    };
    let mut matched_projects: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut unmapped_aliases: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    let mut staged: Vec<(String, PathBuf, u64, String)> = Vec::new();
    let mut seen = HashSet::new();
    let mut total = 0u64;
    for (idx, rec) in records.iter().enumerate() {
        let name = rec["entry"].as_str().ok_or("Missing package entry")?;
        let rel = restore_path(
            provider,
            rec["relative"].as_str().ok_or("Missing relative path")?,
        )?;
        let ext = rel
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| matches!(*e, "json" | "jsonl"))
            .unwrap_or(if provider == "gemini-cli" { "json" } else { "jsonl" });
        let expected = format!("sessions/{idx}.{ext}");
        if name != expected {
            return Err("Invalid package entry name".into());
        }
        let id = rec["id"].as_str().ok_or("Missing session ID")?;
        if !seen.insert(rel.to_string_lossy().to_lowercase()) {
            return Err("Duplicate session path".into());
        }
        if provider == "gemini-cli" {
            let alias = rel
                .components()
                .next()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .unwrap_or_default();
            let src_project = rec["project"].as_str().unwrap_or("").trim();
            if let Some((dst_alias, dst_proj)) =
                gemini_aliases.lookup(&home, &alias)?
            {
                if !src_project.is_empty()
                    && !crate::project_paths::Directory::resolve(dst_proj.as_ref())
                        .same(&crate::project_paths::Directory::resolve(src_project.as_ref()))
                {
                    return Err(format!(
                        "Gemini CLI 项目别名冲突：备份目录别名「{alias}」原属项目「{src_project}」，但目标环境别名「{dst_alias}」已映射到「{dst_proj}」，已阻止静默改挂项目。"
                    )
                    .into());
                }
                matched_projects.insert(dst_proj.to_owned());
            } else if !src_project.is_empty() {
                unmapped_aliases.insert(alias, src_project.to_string());
            }
        }
        let entry = archive.by_name(name)?;
        let expected_size = entry.size();
        if expected_size > MAX_FILE_ENTRY_BYTES
            || total.saturating_add(expected_size) > MAX_FILE_PACKAGE_BYTES
        {
            return Err("Restore package exceeds size limit".into());
        }
        let entry_limit = MAX_FILE_ENTRY_BYTES.min(MAX_FILE_PACKAGE_BYTES.saturating_sub(total));
        let rel_stem = rel.file_stem().and_then(|s| s.to_str());
        let (actual_size, entry_sha256) = validate_and_hash_stream(
            provider,
            id,
            ext,
            rel_stem,
            entry,
            expected_size,
            entry_limit,
        )?;
        total = total.saturating_add(actual_size);
        let dst = root.join(rel);
        for ancestor in dst.ancestors().take_while(|p| *p != root) {
            match fs::symlink_metadata(ancestor) {
                Ok(meta)
                    if meta.file_type().is_symlink()
                        || !ancestor.canonicalize()?.starts_with(&root) =>
                {
                    return Err("Restore path crosses a link".into())
                }
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        if dst.exists() {
            let (dst_len, dst_sha256) = sha256_file(&dst)?;
            if dst_len != actual_size || dst_sha256 != entry_sha256 {
                return Err(format!("目标已有不同内容：{}", dst.display()).into());
            }
        } else {
            staged.push((name.to_owned(), dst, actual_size, entry_sha256));
        }
    }
    let count = staged.len();
    if matches!(req.action, Operation::Import) {
        for (entry_name, dst, expected_size, expected_sha256) in staged {
            let parent = dst.parent().ok_or("Invalid destination")?;
            fs::create_dir_all(parent)?;
            if !parent.canonicalize()?.starts_with(&root) {
                return Err("Destination changed during restore".into());
            }
            let tmp = dst.with_extension(format!("{}.partial", std::process::id()));
            let mut f = File::options().write(true).create_new(true).open(&tmp)?;
            let write = (|| -> Result<()> {
                let entry = archive.by_name(&entry_name)?;
                let mut reader = HashingReader::new(entry, expected_size);
                io::copy(&mut reader, &mut f)?;
                let (written, actual_sha256) = reader.finish();
                if written != expected_size || actual_sha256 != expected_sha256 {
                    return Err("Package entry changed during restore".into());
                }
                f.sync_all()?;
                drop(f);
                fs::hard_link(&tmp, &dst)?;
                Ok(())
            })();
            let _ = fs::remove_file(&tmp);
            write?;
        }
    }
    let mut message = format!(
        "{} 条会话，{} 条与本地相同。",
        count,
        records.len() - count
    );
    if !matched_projects.is_empty() {
        let list: Vec<_> = matched_projects.iter().cloned().collect();
        message.push_str(&format!("\n项目归属核对一致：{}", list.join("、")));
    }
    if !unmapped_aliases.is_empty() {
        let detail = unmapped_aliases
            .iter()
            .map(|(alias, src)| format!("{alias}（原项目：{src}）"))
            .collect::<Vec<_>>()
            .join("、");
        message.push_str(&format!(
            "\n注意：目标环境未配置以下 Gemini 项目别名映射，导入后这些会话将处于「未关联项目」状态（不会改写外部 projects.json）：{detail}"
        ));
    }
    Ok(json!({
        "count": count,
        "message": message,
        "matchedProjects": matched_projects.into_iter().collect::<Vec<_>>(),
        "unmappedProjects": unmapped_aliases.into_iter().map(|(alias, source_project)| json!({"alias": alias, "sourceProject": source_project})).collect::<Vec<_>>()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_packages_restore_into_an_empty_home_and_preserve_conflicts() {
        let root = std::env::temp_dir().join(format!("prism-export-test-{}", std::process::id()));
        for (provider,relative,raw) in [
            ("claude-code","projects/-demo/sess.jsonl","{\"type\":\"user\",\"sessionId\":\"sess\",\"cwd\":\"demo\",\"message\":{\"content\":\"hello\"}}\n"),
            ("gemini-cli","project/chats/session-1.json","{\"sessionId\":\"sess\",\"messages\":[{\"type\":\"user\",\"content\":\"hello\"}]}"),
        ]{
            let home=root.join(provider);
            let src=home.join(relative);
            fs::create_dir_all(src.parent().unwrap()).unwrap();
            fs::write(&src,raw).unwrap();
            let out=root.join(format!("{provider}.{provider}chat"));
            let mut req:OperationRequest=serde_json::from_value(json!({"provider":provider,"language":"en","action":"backup","home":home,"output":out,"ids":["sess"]})).unwrap();
            export(&req).unwrap();
            let dst_home=home.join("restored");
            fs::create_dir(&dst_home).unwrap();
            req.home=Some(dst_home.to_string_lossy().into_owned());req.package=Some(out.to_string_lossy().into_owned());
            req.action=crate::Operation::Inspect;
            assert_eq!(import(&req).unwrap()["count"],1);
            let dst=dst_home.join(relative);
            assert!(!dst.exists());
            req.action=crate::Operation::Import;
            assert_eq!(import(&req).unwrap()["count"],1);
            assert_eq!(fs::read_to_string(&dst).unwrap(),raw);
            assert_eq!(import(&req).unwrap()["count"],0);
            fs::write(&dst,"conflict").unwrap();
            assert!(import(&req).is_err());
            assert_eq!(fs::read_to_string(&dst).unwrap(),"conflict");
        }
        assert!(restore_path("gemini-cli", "../chats/session-x.json").is_err());
        assert!(restore_path("claude-code", "projects/x/CON.jsonl").is_err());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn opencode_export_keeps_only_selected_session_rows() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE session(id TEXT,project_id TEXT);CREATE TABLE project(id TEXT);
        CREATE TABLE message(id TEXT,session_id TEXT,time_created INTEGER,data TEXT);
        CREATE TABLE part(id TEXT,session_id TEXT,time_created INTEGER,data TEXT);
        CREATE TABLE session_message(session_id TEXT,data TEXT);
        INSERT INTO project VALUES ('demo'); INSERT INTO session VALUES ('a','demo'),('b','demo');
        INSERT INTO message VALUES ('m','a',1000,'hello'),('other','b',1200,'private');
        INSERT INTO part VALUES ('p','a',1100,'text');INSERT INTO session_message VALUES('a','new schema');").unwrap();
        let export = opencode_dump(&conn, "a").unwrap();
        assert_eq!(export["messages"].as_array().unwrap().len(), 1);
        assert_eq!(export["parts"][0]["id"], "p");
        assert_eq!(export["session_message"][0]["data"], "new schema");
        assert!(!export.to_string().contains("private"));
    }

    #[test]
    fn large_claude_session_over_128mib_roundtrips_with_streaming_limits() {
        let root = std::env::temp_dir().join(format!(
            "prism-large-export-{}-{}",
            std::process::id(),
            crate::telemetry::now_ms()
        ));
        let src_home = root.join("src");
        let dst_home = root.join("dst");
        let rel = "projects/-big/big-sess.jsonl";
        let src = src_home.join(rel);
        fs::create_dir_all(src.parent().unwrap()).unwrap();
        fs::create_dir_all(&dst_home).unwrap();

        // Write a 130 MiB (> 128 MiB old hard cap) synthetic Claude Code JSONL transcript.
        {
            let mut f = fs::File::create(&src).unwrap();
            let chunk = format!(
                "{{\"type\":\"assistant\",\"sessionId\":\"big-sess\",\"cwd\":\"big\",\"message\":{{\"content\":\"{}\"}}}}\n",
                "A".repeat(65_000)
            );
            let target_bytes: u64 = 130 * 1024 * 1024;
            let mut written = 0u64;
            while written < target_bytes {
                f.write_all(chunk.as_bytes()).unwrap();
                written += chunk.len() as u64;
            }
            f.flush().unwrap();
        }
        let orig_len = fs::metadata(&src).unwrap().len();
        assert!(orig_len > 128 * 1024 * 1024);

        let pkg = root.join("big.claude-codechat");
        let mut req: OperationRequest = serde_json::from_value(json!({
            "provider": "claude-code",
            "language": "zh",
            "action": "backup",
            "home": src_home,
            "output": pkg,
            "ids": ["big-sess"]
        }))
        .unwrap();
        export(&req).unwrap();

        req.home = Some(dst_home.to_string_lossy().into_owned());
        req.package = Some(pkg.to_string_lossy().into_owned());
        req.action = crate::Operation::Inspect;
        assert_eq!(import(&req).unwrap()["count"], 1);

        req.action = crate::Operation::Import;
        assert_eq!(import(&req).unwrap()["count"], 1);
        let restored = dst_home.join(rel);
        assert_eq!(fs::metadata(&restored).unwrap().len(), orig_len);
        // Re-importing the exact same 130 MiB package is idempotent (0 new, no conflict).
        assert_eq!(import(&req).unwrap()["count"], 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn opencode_parent_backup_matches_delete_scope_and_restores_into_empty_db() {
        let root = std::env::temp_dir().join(format!(
            "prism-oc-tree-{}-{}",
            std::process::id(),
            crate::telemetry::now_ms()
        ));
        let src_home = root.join("src");
        let dst_home = root.join("dst");
        fs::create_dir_all(&src_home).unwrap();
        fs::create_dir_all(&dst_home).unwrap();

        let schema = "PRAGMA foreign_keys=ON;
            CREATE TABLE project(id TEXT PRIMARY KEY, worktree TEXT, commands TEXT);
            CREATE TABLE session(id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES project(id), parent_id TEXT REFERENCES session(id) ON DELETE CASCADE, title TEXT, directory TEXT, time_created INTEGER, time_updated INTEGER, time_archived INTEGER);
            CREATE TABLE message(id TEXT PRIMARY KEY, session_id TEXT NOT NULL REFERENCES session(id) ON DELETE CASCADE, time_created INTEGER, data TEXT);
            CREATE TABLE part(id TEXT PRIMARY KEY, session_id TEXT NOT NULL REFERENCES session(id) ON DELETE CASCADE, message_id TEXT, time_created INTEGER, data TEXT);";
        {
            let c = Connection::open(src_home.join("opencode.db")).unwrap();
            c.execute_batch(schema).unwrap();
            c.execute("INSERT INTO project VALUES ('p1','/work/app',NULL)", []).unwrap();
            c.execute("INSERT INTO session VALUES ('parent','p1',NULL,'Parent','/work/app',100,100,NULL)", []).unwrap();
            c.execute("INSERT INTO session VALUES ('child','p1','parent','Child','/work/app',110,110,NULL)", []).unwrap();
            c.execute("INSERT INTO session VALUES ('grandchild','p1','child','Grandchild','/work/app',120,120,NULL)", []).unwrap();
            c.execute("INSERT INTO session VALUES ('unrelated','p1',NULL,'Other','/work/app',130,130,NULL)", []).unwrap();
            c.execute("INSERT INTO message VALUES ('m1','parent',100,'{\"role\":\"user\"}')", []).unwrap();
            c.execute("INSERT INTO message VALUES ('m2','child',110,'{\"role\":\"user\"}')", []).unwrap();
            c.execute("INSERT INTO message VALUES ('m3','grandchild',120,'{\"role\":\"user\"}')", []).unwrap();
        }
        {
            let c = Connection::open(dst_home.join("opencode.db")).unwrap();
            c.execute_batch(schema).unwrap();
        }

        // Delete plan for parent alone expands to 3 sessions (parent + child + grandchild).
        let plan_req: OperationRequest = serde_json::from_value(json!({
            "provider": "opencode",
            "language": "zh",
            "action": "planDelete",
            "home": src_home,
            "ids": ["parent"]
        }))
        .unwrap();
        let plan = crate::opencode_store::operate(&plan_req).unwrap();
        assert_eq!(plan["sessions"].as_array().unwrap().len(), 3);

        // Backup for parent alone MUST expand identically to the same 3 sessions!
        let pkg = root.join("tree.opencodechat");
        let mut req: OperationRequest = serde_json::from_value(json!({
            "provider": "opencode",
            "language": "zh",
            "action": "backup",
            "home": src_home,
            "output": pkg,
            "ids": ["parent"]
        }))
        .unwrap();
        let exported = export(&req).unwrap();
        assert_eq!(exported["count"], 3);
        assert_eq!(exported["subagentCount"], 2);

        // Restore into empty DB with foreign_keys=ON succeeds with parent -> child -> grandchild intact.
        req.home = Some(dst_home.to_string_lossy().into_owned());
        req.package = Some(pkg.to_string_lossy().into_owned());
        req.action = crate::Operation::Import;
        let imported = import(&req).unwrap();
        assert_eq!(imported["count"], 3);

        let dst_conn = Connection::open(dst_home.join("opencode.db")).unwrap();
        let mut stmt = dst_conn
            .prepare("SELECT id, parent_id FROM session ORDER BY time_created ASC")
            .unwrap();
        let rows: Vec<(String, Option<String>)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![
                ("parent".to_string(), None),
                ("child".to_string(), Some("parent".to_string())),
                ("grandchild".to_string(), Some("child".to_string())),
            ]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn claude_shared_session_id_main_and_subagents_have_distinct_ids_and_scopes() {
        let root = std::env::temp_dir().join(format!(
            "prism-claude-sub-{}-{}",
            std::process::id(),
            crate::telemetry::now_ms()
        ));
        let home = root.join("src");
        let proj = home.join("projects/-demo");
        let subs = proj.join("shared-id/subagents");
        fs::create_dir_all(&subs).unwrap();
        fs::write(
            proj.join("shared-id.jsonl"),
            "{\"type\":\"user\",\"sessionId\":\"shared-id\",\"cwd\":\"/work/demo\",\"message\":{\"content\":\"main prompt\"}}\n",
        )
        .unwrap();
        fs::write(
            subs.join("agent-1.jsonl"),
            "{\"type\":\"user\",\"sessionId\":\"shared-id\",\"isSidechain\":true,\"cwd\":\"/work/demo\",\"message\":{\"content\":\"subagent 1\"}}\n",
        )
        .unwrap();
        fs::write(
            subs.join("agent-2.jsonl"),
            "{\"type\":\"user\",\"sessionId\":\"shared-id\",\"isSidechain\":true,\"cwd\":\"/work/demo\",\"message\":{\"content\":\"subagent 2\"}}\n",
        )
        .unwrap();

        let cat = crate::harnesses::read_native_catalog(
            "claude-code",
            Some(home.to_string_lossy().as_ref()),
            "zh",
        )
        .unwrap();
        let sessions = &cat.projects[0].sessions;
        assert_eq!(sessions.len(), 3);
        let ids: HashSet<&str> = sessions.iter().map(|s| s.id.as_str()).collect();
        assert!(ids.contains("shared-id"));
        assert!(ids.contains("shared-id::subagent::agent-1"));
        assert!(ids.contains("shared-id::subagent::agent-2"));
        for s in sessions.iter().filter(|s| s.subagent) {
            assert_eq!(s.parent_id.as_deref(), Some("shared-id"));
        }

        // Backing up ONLY agent-1 exports exactly 1 file and restores cleanly.
        let sub_pkg = root.join("sub1.claude-codechat");
        let mut req: OperationRequest = serde_json::from_value(json!({
            "provider": "claude-code",
            "language": "zh",
            "action": "backup",
            "home": home,
            "output": sub_pkg,
            "ids": ["shared-id::subagent::agent-1"]
        }))
        .unwrap();
        let sub_res = export(&req).unwrap();
        assert_eq!(sub_res["count"], 1);
        let dst_sub = root.join("dst_sub");
        fs::create_dir_all(&dst_sub).unwrap();
        req.home = Some(dst_sub.to_string_lossy().into_owned());
        req.package = Some(sub_pkg.to_string_lossy().into_owned());
        req.action = crate::Operation::Import;
        assert_eq!(import(&req).unwrap()["count"], 1);
        assert!(dst_sub.join("projects/-demo/shared-id/subagents/agent-1.jsonl").is_file());
        assert!(!dst_sub.join("projects/-demo/shared-id.jsonl").exists());

        // Backing up main exports main + BOTH subagents (3 total, matching delete scope).
        let full_pkg = root.join("full.claude-codechat");
        let mut full_req: OperationRequest = serde_json::from_value(json!({
            "provider": "claude-code",
            "language": "zh",
            "action": "backup",
            "home": home,
            "output": full_pkg,
            "ids": ["shared-id"]
        }))
        .unwrap();
        let full_res = export(&full_req).unwrap();
        assert_eq!(full_res["count"], 3);
        assert_eq!(full_res["subagentCount"], 2);
        let dst_full = root.join("dst_full");
        fs::create_dir_all(&dst_full).unwrap();
        full_req.home = Some(dst_full.to_string_lossy().into_owned());
        full_req.package = Some(full_pkg.to_string_lossy().into_owned());
        full_req.action = crate::Operation::Import;
        assert_eq!(import(&full_req).unwrap()["count"], 3);
        assert!(dst_full.join("projects/-demo/shared-id.jsonl").is_file());
        assert!(dst_full.join("projects/-demo/shared-id/subagents/agent-1.jsonl").is_file());
        assert!(dst_full.join("projects/-demo/shared-id/subagents/agent-2.jsonl").is_file());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gemini_jsonl_patch_session_supports_catalog_preview_backup_trash_and_restore() {
        let root = std::env::temp_dir().join(format!(
            "prism-gemini-jsonl-{}-{}",
            std::process::id(),
            crate::telemetry::now_ms()
        ));
        let home = root.join("src");
        let rel = "proj-a/chats/session-2026-12-07.jsonl";
        let file = home.join(rel);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let raw = concat!(
            "{\"sessionId\":\"gem-jsonl-1\",\"startTime\":\"2026-12-07T01:00:00Z\",\"lastUpdated\":\"2026-12-07T01:01:00Z\"}\n",
            "{\"$set\":{\"messages\":[{\"type\":\"user\",\"timestamp\":\"2026-12-07T01:00:05Z\",\"content\":\"Explain Gemini JSONL patches\"}]}}\n",
            "{\"type\":\"gemini\",\"timestamp\":\"2026-12-07T01:00:20Z\",\"model\":\"gemini-2.5-pro\",\"content\":\"Patch format preserves incremental history.\"}\n"
        );
        fs::write(&file, raw).unwrap();

        // 1. Catalog discovers .jsonl session with exact sessionId and user title.
        let cat = crate::harnesses::read_native_catalog(
            "gemini-cli",
            Some(home.to_string_lossy().as_ref()),
            "zh",
        )
        .unwrap();
        assert_eq!(cat.projects.len(), 1);
        assert_eq!(cat.projects[0].sessions.len(), 1);
        let sess = &cat.projects[0].sessions[0];
        assert_eq!(sess.id, "gem-jsonl-1");
        assert!(sess.title.contains("Explain Gemini JSONL patches"));

        // 2. Preview reads both messages cleanly.
        let prev = crate::harnesses::read_native_preview(
            "gemini-cli",
            Some(home.to_string_lossy().as_ref()),
            "gem-jsonl-1",
            Some(&sess.path),
            0,
        )
        .unwrap();
        assert_eq!(prev.total, 2);
        assert!(prev.messages[1].text.contains("Patch format preserves incremental history."));

        // 3. Export -> Trash -> Restore from Trash -> Import into empty home preserves raw bytes verbatim.
        let pkg = root.join("gem.gemini-clichat");
        let mut req: OperationRequest = serde_json::from_value(json!({
            "provider": "gemini-cli",
            "language": "zh",
            "action": "backup",
            "home": home,
            "output": pkg,
            "ids": ["gem-jsonl-1"]
        }))
        .unwrap();
        export(&req).unwrap();

        let mut trash_req: OperationRequest = serde_json::from_value(json!({
            "provider": "gemini-cli",
            "language": "zh",
            "action": "planDelete",
            "home": home,
            "ids": ["gem-jsonl-1"]
        }))
        .unwrap();
        trash_req.token = crate::native_trash::operate(&trash_req).unwrap()["token"]
            .as_str()
            .map(String::from);
        trash_req.action = crate::Operation::Delete;
        crate::native_trash::operate(&trash_req).unwrap();
        assert!(!file.exists());

        trash_req.action = crate::Operation::Trash;
        trash_req.id = crate::native_trash::operate(&trash_req).unwrap()["items"][0]["id"]
            .as_str()
            .map(String::from);
        trash_req.action = crate::Operation::Restore;
        crate::native_trash::operate(&trash_req).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), raw);

        let dst = root.join("dst");
        fs::create_dir_all(&dst).unwrap();
        req.home = Some(dst.to_string_lossy().into_owned());
        req.package = Some(pkg.to_string_lossy().into_owned());
        req.action = crate::Operation::Import;
        assert_eq!(import(&req).unwrap()["count"], 1);
        assert_eq!(fs::read_to_string(dst.join(rel)).unwrap(), raw);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn export_rejects_truncated_claude_jsonl_and_accepts_legacy_gemini_without_session_id() {
        let root = std::env::temp_dir().join(format!(
            "prism-export-compat-{}-{}",
            std::process::id(),
            crate::telemetry::now_ms()
        ));

        // 1. Claude Code JSONL with 1 valid line + 1 half-written trailing line -> export MUST fail (no false success!).
        let claude_home = root.join("claude");
        let claude_file = claude_home.join("projects/-demo/writing.jsonl");
        fs::create_dir_all(claude_file.parent().unwrap()).unwrap();
        fs::write(
            &claude_file,
            "{\"type\":\"user\",\"sessionId\":\"writing\",\"cwd\":\"demo\",\"message\":{\"content\":\"ok\"}}\n{\"type\":\"assistant\",\"sessionId\":\"writing\",\"message\":{\"content\":\"half",
        )
        .unwrap();
        let bad_pkg = root.join("writing.claude-codechat");
        let bad_req: OperationRequest = serde_json::from_value(json!({
            "provider": "claude-code",
            "language": "zh",
            "action": "backup",
            "home": claude_home,
            "output": bad_pkg,
            "ids": ["writing"]
        }))
        .unwrap();
        let err = export(&bad_req).unwrap_err().to_string();
        assert!(err.contains("写入中") || err.contains("不完整"), "{err}");
        assert!(!bad_pkg.exists(), "failed export must not publish a package");

        // 2. Legacy Gemini JSON with valid messages array but omitted sessionId -> consistent filename-stem ID across catalog, export, inspect, import!
        let gem_home = root.join("gem");
        let rel = "proj-legacy/chats/session-legacy-01.json";
        let gem_file = gem_home.join(rel);
        fs::create_dir_all(gem_file.parent().unwrap()).unwrap();
        let legacy_raw = "{\"messages\":[{\"type\":\"user\",\"content\":\"legacy hello\"},{\"type\":\"gemini\",\"content\":\"legacy reply\"}]}";
        fs::write(&gem_file, legacy_raw).unwrap();

        let cat = crate::harnesses::read_native_catalog(
            "gemini-cli",
            Some(gem_home.to_string_lossy().as_ref()),
            "zh",
        )
        .unwrap();
        assert_eq!(cat.projects[0].sessions[0].id, "session-legacy-01");

        let gem_pkg = root.join("legacy.gemini-clichat");
        let mut gem_req: OperationRequest = serde_json::from_value(json!({
            "provider": "gemini-cli",
            "language": "zh",
            "action": "backup",
            "home": gem_home,
            "output": gem_pkg,
            "ids": ["session-legacy-01"]
        }))
        .unwrap();
        export(&gem_req).unwrap();

        let dst_home = root.join("gem-dst");
        fs::create_dir_all(&dst_home).unwrap();
        gem_req.home = Some(dst_home.to_string_lossy().into_owned());
        gem_req.package = Some(gem_pkg.to_string_lossy().into_owned());
        gem_req.action = crate::Operation::Inspect;
        assert_eq!(import(&gem_req).unwrap()["count"], 1);
        gem_req.action = crate::Operation::Import;
        assert_eq!(import(&gem_req).unwrap()["count"], 1);
        assert_eq!(fs::read_to_string(dst_home.join(rel)).unwrap(), legacy_raw);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn opencode_global_project_id_preserves_distinct_directories_in_catalog_and_manifest() {
        let root = std::env::temp_dir().join(format!(
            "prism-oc-global-{}-{}",
            std::process::id(),
            crate::telemetry::now_ms()
        ));
        let home = root.join("oc");
        fs::create_dir_all(&home).unwrap();
        {
            let c = Connection::open(home.join("opencode.db")).unwrap();
            c.execute_batch(
                "CREATE TABLE project(id TEXT PRIMARY KEY, worktree TEXT, commands TEXT);
                 CREATE TABLE session(id TEXT PRIMARY KEY, project_id TEXT, parent_id TEXT, title TEXT, directory TEXT, time_created INTEGER, time_updated INTEGER, time_archived INTEGER);
                 CREATE TABLE message(id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
                 CREATE TABLE part(id TEXT PRIMARY KEY, session_id TEXT, message_id TEXT, time_created INTEGER, data TEXT);
                 INSERT INTO project VALUES ('global', '', NULL);
                 INSERT INTO session VALUES ('sa', 'global', NULL, 'Session A', '/work/dir-a', 100, 100, NULL);
                 INSERT INTO session VALUES ('sb', 'global', NULL, 'Session B', '/work/dir-b', 200, 200, NULL);",
            )
            .unwrap();
        }
        let cat = crate::harnesses::read_native_catalog(
            "opencode",
            Some(home.to_string_lossy().as_ref()),
            "zh",
        )
        .unwrap();
        let paths: HashSet<&str> = cat.projects.iter().map(|p| p.path.as_str()).collect();
        assert!(paths.contains("/work/dir-a"));
        assert!(paths.contains("/work/dir-b"));
        assert_eq!(cat.projects.len(), 2);

        let pkg = root.join("global.opencodechat");
        let req: OperationRequest = serde_json::from_value(json!({
            "provider": "opencode",
            "language": "zh",
            "action": "backup",
            "home": home,
            "output": pkg,
            "ids": ["sa", "sb"]
        }))
        .unwrap();
        export(&req).unwrap();

        let mut archive = zip::ZipArchive::new(File::open(&pkg).unwrap()).unwrap();
        let mut raw_manifest = String::new();
        archive
            .by_name("manifest.json")
            .unwrap()
            .read_to_string(&mut raw_manifest)
            .unwrap();
        let manifest: Value = serde_json::from_str(&raw_manifest).unwrap();
        let map: HashMap<String, String> = manifest["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| {
                (
                    s["id"].as_str().unwrap().to_string(),
                    s["project"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        assert_eq!(map.get("sa").map(String::as_str), Some("/work/dir-a"));
        assert_eq!(map.get("sb").map(String::as_str), Some("/work/dir-b"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gemini_cross_home_import_blocks_alias_conflict_and_discloses_unmapped_empty_target() {
        let root = std::env::temp_dir().join(format!(
            "prism-gem-alias-{}-{}",
            std::process::id(),
            crate::telemetry::now_ms()
        ));
        let src_root = root.join("src");
        let src_home = src_root.join("tmp");
        let rel = "shared-alias/chats/session-alias.json";
        let src_file = src_home.join(rel);
        fs::create_dir_all(src_file.parent().unwrap()).unwrap();
        fs::write(
            src_root.join("projects.json"),
            r#"{"projects":{"E:/work/projA":"shared-alias"}}"#,
        )
        .unwrap();
        let raw = r#"{"sessionId":"alias-1","messages":[{"type":"user","content":"from A"}]}"#;
        fs::write(&src_file, raw).unwrap();

        let pkg = root.join("alias.gemini-clichat");
        let export_req: OperationRequest = serde_json::from_value(json!({
            "provider": "gemini-cli",
            "language": "zh",
            "action": "backup",
            "home": src_home,
            "output": pkg,
            "ids": ["alias-1"]
        }))
        .unwrap();
        export(&export_req).unwrap();

        // 1. Conflicting target where shared-alias points to projB -> MUST reject BOTH Inspect and Import!
        let conflict_root = root.join("dst-conflict");
        let conflict_home = conflict_root.join("tmp");
        fs::create_dir_all(&conflict_home).unwrap();
        fs::write(
            conflict_root.join("projects.json"),
            r#"{"projects":{"E:/work/projB":"shared-alias"}}"#,
        )
        .unwrap();
        let mut conflict_req: OperationRequest = serde_json::from_value(json!({
            "provider": "gemini-cli",
            "language": "zh",
            "action": "inspect",
            "home": conflict_home,
            "package": pkg
        }))
        .unwrap();
        let err = import(&conflict_req).unwrap_err().to_string();
        assert!(err.contains("projA") && err.contains("projB"), "{err}");
        conflict_req.action = crate::Operation::Import;
        assert!(import(&conflict_req).is_err());
        assert!(!conflict_home.join(rel).exists());

        // 2. Empty target without projects.json -> discloses original project + unlinked status without writing outside home!
        let empty_root = root.join("dst-empty");
        let empty_home = empty_root.join("tmp");
        fs::create_dir_all(&empty_home).unwrap();
        let mut empty_req: OperationRequest = serde_json::from_value(json!({
            "provider": "gemini-cli",
            "language": "zh",
            "action": "inspect",
            "home": empty_home,
            "package": pkg
        }))
        .unwrap();
        let inspected = import(&empty_req).unwrap();
        assert!(inspected["message"].as_str().unwrap().contains("projA"));
        assert!(inspected["message"].as_str().unwrap().contains("未关联项目"));
        assert_eq!(inspected["unmappedProjects"].as_array().unwrap().len(), 1);
        empty_req.action = crate::Operation::Import;
        let imported = import(&empty_req).unwrap();
        assert_eq!(imported["count"], 1);
        assert_eq!(fs::read_to_string(empty_home.join(rel)).unwrap(), raw);
        assert!(!empty_root.join("projects.json").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn export_enforces_same_10000_session_limit_as_import() {
        let root = std::env::temp_dir().join(format!(
            "prism-export-10001-{}-{}",
            std::process::id(),
            crate::telemetry::now_ms()
        ));
        let home = root.join("oc");
        fs::create_dir_all(&home).unwrap();
        {
            let mut c = Connection::open(home.join("opencode.db")).unwrap();
            c.execute_batch(
                "CREATE TABLE project(id TEXT PRIMARY KEY, worktree TEXT, commands TEXT);
                 CREATE TABLE session(id TEXT PRIMARY KEY, project_id TEXT, parent_id TEXT, title TEXT, directory TEXT, time_created INTEGER, time_updated INTEGER, time_archived INTEGER);
                 CREATE TABLE message(id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
                 CREATE TABLE part(id TEXT PRIMARY KEY, session_id TEXT, message_id TEXT, time_created INTEGER, data TEXT);
                 INSERT INTO project VALUES ('p1', '/work/huge', NULL);",
            )
            .unwrap();
            let tx = c.transaction().unwrap();
            {
                let mut stmt = tx
                    .prepare("INSERT INTO session VALUES (?1, 'p1', NULL, 's', '/work/huge', 100, 100, NULL)")
                    .unwrap();
                for i in 0..=MAX_PACKAGE_SESSIONS {
                    stmt.execute([format!("s-{i}")]).unwrap();
                }
            }
            tx.commit().unwrap();
        }
        let cat = crate::harnesses::read_native_catalog(
            "opencode",
            Some(home.to_string_lossy().as_ref()),
            "zh",
        )
        .unwrap();
        let proj_id = cat.projects[0].id.clone();
        let pkg = root.join("too-many.opencodechat");
        let req: OperationRequest = serde_json::from_value(json!({
            "provider": "opencode",
            "language": "zh",
            "action": "backup",
            "home": home,
            "output": pkg,
            "projectIds": [proj_id],
            "includeDescendants": false
        }))
        .unwrap();
        let err = export(&req).unwrap_err().to_string();
        assert!(err.contains("10000"), "{err}");
        assert!(!pkg.exists(), "over-limit export must not publish a package");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn project_backup_respects_include_descendants_false_for_claude_and_opencode() {
        let root = std::env::temp_dir().join(format!(
            "prism-proj-nodesc-{}-{}",
            std::process::id(),
            crate::telemetry::now_ms()
        ));

        // 1. Claude Code: 1 parent + 2 subagents
        let claude_home = root.join("claude");
        let proj_dir = claude_home.join("projects/-demo");
        let subs_dir = proj_dir.join("main-1/subagents");
        fs::create_dir_all(&subs_dir).unwrap();
        fs::write(
            proj_dir.join("main-1.jsonl"),
            "{\"type\":\"user\",\"sessionId\":\"main-1\",\"cwd\":\"/work/demo\",\"message\":{\"content\":\"parent\"}}\n",
        )
        .unwrap();
        fs::write(
            subs_dir.join("agent-1.jsonl"),
            "{\"type\":\"user\",\"sessionId\":\"main-1\",\"isSidechain\":true,\"cwd\":\"/work/demo\",\"message\":{\"content\":\"c1\"}}\n",
        )
        .unwrap();
        fs::write(
            subs_dir.join("agent-2.jsonl"),
            "{\"type\":\"user\",\"sessionId\":\"main-1\",\"isSidechain\":true,\"cwd\":\"/work/demo\",\"message\":{\"content\":\"c2\"}}\n",
        )
        .unwrap();
        let claude_cat = crate::harnesses::read_native_catalog(
            "claude-code",
            Some(claude_home.to_string_lossy().as_ref()),
            "zh",
        )
        .unwrap();
        let claude_proj_id = claude_cat.projects[0].id.clone();

        let claude_main_only = root.join("claude-main-only.claude-codechat");
        let res_no_desc = export(
            &serde_json::from_value(json!({
                "provider": "claude-code",
                "language": "zh",
                "action": "backup",
                "home": claude_home,
                "output": claude_main_only,
                "projectIds": [claude_proj_id],
                "includeDescendants": false
            }))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(res_no_desc["count"], 1);
        assert_eq!(res_no_desc["subagentCount"], 0);

        let claude_with_desc = root.join("claude-with-desc.claude-codechat");
        let res_with_desc = export(
            &serde_json::from_value(json!({
                "provider": "claude-code",
                "language": "zh",
                "action": "backup",
                "home": claude_home,
                "output": claude_with_desc,
                "projectIds": [claude_proj_id],
                "includeDescendants": true
            }))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(res_with_desc["count"], 3);
        assert_eq!(res_with_desc["subagentCount"], 2);

        // 2. OpenCode: 1 parent + 1 child
        let oc_home = root.join("oc");
        fs::create_dir_all(&oc_home).unwrap();
        {
            let c = Connection::open(oc_home.join("opencode.db")).unwrap();
            c.execute_batch(
                "CREATE TABLE project(id TEXT PRIMARY KEY, worktree TEXT, commands TEXT);
                 CREATE TABLE session(id TEXT PRIMARY KEY, project_id TEXT, parent_id TEXT, title TEXT, directory TEXT, time_created INTEGER, time_updated INTEGER, time_archived INTEGER);
                 CREATE TABLE message(id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
                 CREATE TABLE part(id TEXT PRIMARY KEY, session_id TEXT, message_id TEXT, time_created INTEGER, data TEXT);
                 INSERT INTO project VALUES ('p1', '/work/demo', NULL);
                 INSERT INTO session VALUES ('p', 'p1', NULL, 'Parent', '/work/demo', 100, 100, NULL);
                 INSERT INTO session VALUES ('c', 'p1', 'p', 'Child', '/work/demo', 110, 110, NULL);",
            )
            .unwrap();
        }
        let oc_cat = crate::harnesses::read_native_catalog(
            "opencode",
            Some(oc_home.to_string_lossy().as_ref()),
            "zh",
        )
        .unwrap();
        let oc_proj_id = oc_cat.projects[0].id.clone();

        let oc_main_only = root.join("oc-main-only.opencodechat");
        let oc_res_no_desc = export(
            &serde_json::from_value(json!({
                "provider": "opencode",
                "language": "zh",
                "action": "backup",
                "home": oc_home,
                "output": oc_main_only,
                "projectIds": [oc_proj_id],
                "includeDescendants": false
            }))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(oc_res_no_desc["count"], 1);
        assert_eq!(oc_res_no_desc["subagentCount"], 0);

        let oc_with_desc = root.join("oc-with-desc.opencodechat");
        let oc_res_with_desc = export(
            &serde_json::from_value(json!({
                "provider": "opencode",
                "language": "zh",
                "action": "backup",
                "home": oc_home,
                "output": oc_with_desc,
                "projectIds": [oc_proj_id],
                "includeDescendants": true
            }))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(oc_res_with_desc["count"], 2);
        assert_eq!(oc_res_with_desc["subagentCount"], 1);

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn gemini_windows_case_differing_alias_blocks_cross_project_import() {
        for (src_alias, dst_alias) in [("Alpha", "alpha"), ("Équipe", "équipe")] {
            check_gemini_alias_conflict(src_alias, dst_alias);
        }
    }

    #[cfg(windows)]
    fn check_gemini_alias_conflict(src_alias: &str, dst_alias: &str) {
        let root = std::env::temp_dir().join(format!(
            "prism-gem-case-{}-{}",
            std::process::id(),
            crate::telemetry::now_ms()
        ));
        let src_root = root.join("src");
        let src_home = src_root.join("tmp");
        let rel = format!("{src_alias}/chats/session-case.json");
        let src_file = src_home.join(rel);
        fs::create_dir_all(src_file.parent().unwrap()).unwrap();
        fs::write(
            src_root.join("projects.json"),
            json!({"projects":{"E:/work/projA":src_alias}}).to_string(),
        )
        .unwrap();
        fs::write(
            &src_file,
            r#"{"sessionId":"case-1","messages":[{"type":"user","content":"from Alpha"}]}"#,
        )
        .unwrap();

        let pkg = root.join("case.gemini-clichat");
        export(
            &serde_json::from_value(json!({
                "provider": "gemini-cli",
                "language": "zh",
                "action": "backup",
                "home": src_home,
                "output": pkg,
                "ids": ["case-1"]
            }))
            .unwrap(),
        )
        .unwrap();

        let dst_root = root.join("dst");
        let dst_home = dst_root.join("tmp");
        fs::create_dir_all(dst_home.join(dst_alias).join("chats")).unwrap();
        fs::write(
            dst_root.join("projects.json"),
            json!({"projects":{"E:/work/projB":dst_alias}}).to_string(),
        )
        .unwrap();

        let mut req: OperationRequest = serde_json::from_value(json!({
            "provider": "gemini-cli",
            "language": "zh",
            "action": "inspect",
            "home": dst_home,
            "package": pkg
        }))
        .unwrap();
        let err = import(&req).unwrap_err().to_string();
        assert!(err.contains("projA") && err.contains("projB"), "{err}");
        assert!(err.contains(src_alias) && err.contains(dst_alias), "{err}");

        req.action = crate::Operation::Import;
        assert!(import(&req).is_err());
        assert!(!dst_home.join(dst_alias).join("chats/session-case.json").exists());

        let _ = fs::remove_dir_all(&root);
    }
}
