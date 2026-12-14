use crate::{harnesses, native_export::restore_path, Operation, OperationRequest};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
};
use walkdir::WalkDir;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const MARKER: &str = ".prismdeck-trash-";

struct Entry {
    path: PathBuf,
    relative: PathBuf,
    hash: String,
    session: harnesses::NativeSession,
}

fn digest(path: &Path) -> Result<String> {
    let mut input = fs::File::open(path)?;
    let mut hash = Sha256::new();
    io::copy(&mut input, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

#[derive(Clone)]
struct TrashRecord {
    id: String,
    path: PathBuf,
    trash_path: PathBuf,
    original: PathBuf,
    batch_id: String,
}

fn trash_entries(root: &Path, provider: &str) -> Vec<TrashRecord> {
    let mut out = Vec::new();
    for entry in WalkDir::new(root)
        .max_depth(6)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
    {
        let path = entry.path();
        let Some(name) = entry.file_name().to_str() else { continue };
        let Some((base, suffix)) = name.rsplit_once(MARKER) else {
            continue;
        };
        // A previous process may have stopped between staging and unlinking.
        // Keep both the batch and the UI identity of the original trash entry.
        let tag = match suffix.split_once(".purging-") {
            Some((tag, stage)) => {
                let mut numbers = stage.split('-');
                if !(0..3).all(|_| numbers.next().is_some_and(|n|
                    !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
                )) || numbers.next().is_some() { continue; }
                tag
            }
            None => suffix,
        };
        if tag.len() != 32 || !tag.bytes().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let original = path.with_file_name(base);
        let Ok(rel) = original.strip_prefix(root) else {
            continue;
        };
        if restore_path(provider, &rel.to_string_lossy()).is_err() {
            continue;
        }
        let trash_path = path.with_file_name(format!("{base}{MARKER}{tag}"));
        let id = format!("{:x}", Sha256::digest(trash_path.to_string_lossy().as_bytes()));
        out.push(TrashRecord {
            id,
            path: path.to_owned(),
            trash_path,
            original,
            batch_id: tag[..28].to_string(),
        });
    }
    out.sort_by(|a, b| a.original.cmp(&b.original));
    out
}

fn claude_subagent_dir_for_main(original: &Path) -> Option<PathBuf> {
    let parent_name = original
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str());
    if parent_name == Some("subagents") {
        return None;
    }
    Some(original.parent()?.join(original.file_stem()?).join("subagents"))
}

fn claude_family_stem_root(original: &Path) -> Option<PathBuf> {
    if original
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        == Some("subagents")
    {
        let stem_dir = original.parent()?.parent()?;
        return Some(stem_dir.with_extension("jsonl"));
    }
    Some(original.to_path_buf())
}

struct TrashGroup {
    primary: TrashRecord,
    members: Vec<TrashRecord>,
    other_related_in_trash: usize,
}

/// Groups same-batch Claude Code parent+subagent trashed files into a single atomic family
/// so restoring/purging a deleted tree never leaves orphaned subagents stranded in trash.
fn group_trash_entries(provider: &str, entries: Vec<TrashRecord>) -> Vec<TrashGroup> {
    if provider != "claude-code" {
        return entries
            .into_iter()
            .map(|r| TrashGroup {
                members: vec![r.clone()],
                primary: r,
                other_related_in_trash: 0,
            })
            .collect();
    }

    // Count all records per logical family root (main .jsonl path) across all batches for cross-batch disclosure.
    let mut family_totals: HashMap<PathBuf, usize> = HashMap::new();
    let mut children: HashMap<(&str, &Path), Vec<usize>> = HashMap::new();
    for (index, r) in entries.iter().enumerate() {
        if let Some(root_file) = claude_family_stem_root(&r.original) {
            *family_totals.entry(root_file).or_insert(0) += 1;
        }
        // Index by batch and full ancestor path, preserving the sorted member
        // order and keeping identically named families in other projects apart.
        for dir in r.original.ancestors().filter(|p| p.ends_with("subagents")) {
            children.entry((&r.batch_id, dir)).or_default().push(index);
        }
    }

    let mut assigned = vec![false; entries.len()];
    let mut groups = Vec::new();

    // Pass 1: Attach same-batch subagents to their main session file.
    for i in 0..entries.len() {
        let Some(sub_dir) = claude_subagent_dir_for_main(&entries[i].original) else {
            continue;
        };
        assigned[i] = true;
        let mut members = vec![entries[i].clone()];
        let key = (entries[i].batch_id.as_str(), sub_dir.as_path());
        for &j in children.get(&key).into_iter().flatten() {
            if !assigned[j] {
                assigned[j] = true;
                members.push(entries[j].clone());
            }
        }
        let family_total = claude_family_stem_root(&entries[i].original)
            .and_then(|rf| family_totals.get(&rf).copied())
            .unwrap_or(members.len());
        groups.push(TrashGroup {
            other_related_in_trash: family_total.saturating_sub(members.len()),
            primary: entries[i].clone(),
            members,
        });
    }

    // Pass 2: Any remaining standalone/individually-trashed subagents appear independently,
    // disclosing how many related family files also exist in trash.
    for i in 0..entries.len() {
        if assigned[i] {
            continue;
        }
        let family_total = claude_family_stem_root(&entries[i].original)
            .and_then(|rf| family_totals.get(&rf).copied())
            .unwrap_or(1);
        groups.push(TrashGroup {
            other_related_in_trash: family_total.saturating_sub(1),
            primary: entries[i].clone(),
            members: vec![entries[i].clone()],
        });
    }
    groups
}

fn rollback_staged(staged: &[(PathBuf, PathBuf, String)]) -> Vec<String> {
    let mut failures = Vec::new();
    for (original, target, _) in staged.iter().rev() {
        if let Err(err) = fs::rename(target, original) {
            failures.push(format!("{} ({err})", target.display()));
        }
    }
    failures
}

fn unique_trash_tag(base_nanos: u128, index: usize) -> String {
    let hi = base_nanos & ((1u128 << 112) - 1);
    format!("{hi:028x}{:04x}", index & 0xffff)
}

pub(crate) fn operate(req: &OperationRequest) -> Result<Value> {
    let provider = req.provider.as_str();
    let home = req
        .home
        .as_ref()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| harnesses::default_home_for(provider));
    if matches!(req.action, Operation::Trash) && !home.is_dir() {
        return Ok(json!({"items":[]}));
    }
    let root = home.canonicalize()?;
    if matches!(
        req.action,
        Operation::Trash | Operation::Restore | Operation::Purge
    ) {
        // Files in transit are recoverable records. Serialize their consumption
        // across desktop instances; the OS releases the lock on process exit.
        let _lock = if matches!(req.action, Operation::Restore | Operation::Purge) {
            let lock = fs::File::options().read(true).write(true).create(true).truncate(false)
                .open(root.join(".prismdeck-trash.lock"))?;
            lock.try_lock().map_err(|e| format!("无法锁定回收站，请重试：{e}"))?;
            Some(lock)
        } else { None };
        let entries = trash_entries(&root, provider);
        let groups = group_trash_entries(provider, entries);
        if matches!(req.action, Operation::Trash) {
            let items: Vec<_> = groups
                .into_iter()
                .map(|g| {
                    let base_name = g
                        .primary
                        .original
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    let child_count = g.members.len().saturating_sub(1);
                    let mut title = if child_count > 0 {
                        format!("{base_name}（含 {child_count} 条关联子代理，将整树还原）")
                    } else {
                        base_name
                    };
                    if g.other_related_in_trash > 0 {
                        title.push_str(&format!(
                            " · 回收站另有 {} 条关联条目",
                            g.other_related_in_trash
                        ));
                    }
                    let total_bytes: u64 = g
                        .members
                        .iter()
                        .map(|m| m.path.metadata().map(|md| md.len()).unwrap_or(0))
                        .sum();
                    json!({
                        "id": g.primary.id,
                        "title": title,
                        "path": g.primary.original.parent(),
                        "originalPath": g.primary.original,
                        "bytes": total_bytes,
                        "deleted": "",
                        "projectHandled": true,
                        "memberCount": g.members.len(),
                        "relatedCount": g.other_related_in_trash
                    })
                })
                .collect();
            return Ok(json!({"items":items}));
        }
        let group = groups
            .into_iter()
            .find(|g| {
                Some(&g.primary.id) == req.id.as_ref()
                    || g.members.iter().any(|m| Some(&m.id) == req.id.as_ref())
            })
            .ok_or("回收站条目已变化")?;
        let mut already_linked = HashSet::new();
        if matches!(req.action, Operation::Restore) {
            // Pre-check EVERY target path in the family before touching disk so restore is all-or-nothing!
            for member in &group.members {
                if member.original.exists() {
                    // A restore can stop after linking live files but before
                    // removing the staged names. Never accept a replacement.
                    if member.path != member.trash_path
                        && fs::symlink_metadata(&member.original)?.is_file()
                        && same_file::is_same_file(&member.path, &member.original)?
                    {
                        already_linked.insert(member.original.clone());
                        continue;
                    }
                    return Err(format!(
                        "目标位置已存在同名会话文件，未执行还原：{}",
                        member.original.display()
                    )
                    .into());
                }
            }
        }
        // Phase 1 (both Purge and Restore): Atomically stage EVERY trash file via rename before
        // removing or linking anything. On Windows, if any member is locked, ALL previously staged
        // members are rolled back so the trash group stays 100% intact (never half-purged!).
        let stage_nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let pid = std::process::id();
        let mut staged: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::with_capacity(group.members.len());
        for (idx, member) in group.members.iter().enumerate() {
            let staging = member.path.with_file_name(format!(
                "{}.purging-{pid}-{stage_nonce}-{idx}",
                member
                    .trash_path
                    .file_name()
                    .ok_or("Invalid trash filename")?
                    .to_string_lossy()
            ));
            if let Err(err) = fs::rename(&member.path, &staging) {
                let mut rb_errs = Vec::new();
                for (orig_trash, stg, _) in staged.iter().rev() {
                    if let Err(re) = fs::rename(stg, orig_trash) {
                        rb_errs.push(format!("{} ({re})", orig_trash.display()));
                    }
                }
                let action_cn = if matches!(req.action, Operation::Restore) {
                    "还原"
                } else {
                    "清除"
                };
                return Err(if rb_errs.is_empty() {
                    format!(
                        "无法{action_cn}回收站分组（{}：{err}），已自动回滚其余 {} 个关联文件，原回收站分组保持完整。",
                        member.original.display(),
                        staged.len()
                    )
                    .into()
                } else {
                    format!(
                        "无法{action_cn}回收站分组（{}：{err}），部分回滚失败：{}",
                        member.original.display(),
                        rb_errs.join("; ")
                    )
                    .into()
                });
            }
            staged.push((member.path.clone(), staging, member.original.clone()));
        }
        if matches!(req.action, Operation::Restore) {
            let mut linked: Vec<PathBuf> = Vec::with_capacity(staged.len());
            for (_, staging, original) in &staged {
                if already_linked.contains(original) { continue; }
                if let Some(parent) = original.parent() {
                    if let Err(err) = fs::create_dir_all(parent) {
                        for prev in linked.iter().rev() {
                            let _ = fs::remove_file(prev);
                        }
                        for (orig_trash, stg, _) in staged.iter().rev() {
                            let _ = fs::rename(stg, orig_trash);
                        }
                        return Err(err.into());
                    }
                }
                if let Err(err) = fs::hard_link(staging, original) {
                    for prev in linked.iter().rev() {
                        let _ = fs::remove_file(prev);
                    }
                    for (orig_trash, stg, _) in staged.iter().rev() {
                        let _ = fs::rename(stg, orig_trash);
                    }
                    return Err(err.into());
                }
                linked.push(original.clone());
            }
        }
        for (_, staging, _) in &staged {
            fs::remove_file(staging)?;
        }
        let count = group.members.len();
        return Ok(json!({
            "count": count,
            "relatedRemaining": group.other_related_in_trash
        }));
    }
    if req.project_mode.as_deref().is_some_and(|m| m != "none") {
        return Err("此来源仅支持清理会话文件".into());
    }
    let ids = req
        .ids
        .clone()
        .unwrap_or_default()
        .into_iter()
        .collect::<HashSet<_>>();
    if ids.is_empty() {
        return Err("请选择会话".into());
    }
    let cat = harnesses::read_native_catalog(provider, req.home.as_deref(), &req.language)?;
    let sessions: Vec<_> = cat.projects.into_iter().flat_map(|p| p.sessions).collect();
    let parents: HashSet<_> = sessions
        .iter()
        .filter(|s| ids.contains(&s.id) && !s.subagent)
        .filter_map(|s| {
            let p = Path::new(&s.path);
            Some(p.parent()?.join(p.file_stem()?).join("subagents"))
        })
        .collect();
    let mut found = HashSet::new();
    let mut rows = Vec::new();
    for session in sessions {
        let path = Path::new(&session.path);
        if !ids.contains(&session.id)
            && (parents.is_empty() || !path.ancestors().any(|p| parents.contains(p)))
        {
            continue;
        }
        let actual = path.canonicalize()?;
        let relative = actual.strip_prefix(&root)?.to_path_buf();
        restore_path(provider, &relative.to_string_lossy())?;
        if fs::symlink_metadata(path)?.file_type().is_symlink() {
            return Err("Session file is a link".into());
        }
        found.insert(session.id.clone());
        rows.push(Entry {
            hash: digest(&actual)?,
            path: actual,
            relative,
            session,
        });
    }
    if !ids.is_subset(&found) {
        return Err("会话列表已变化，请刷新。".into());
    }
    rows.sort_by(|a, b| a.relative.cmp(&b.relative));
    let mut fingerprint = Sha256::new();
    fingerprint.update(serde_json::to_vec(&(provider, &root, req.permanent))?);
    for r in &rows {
        fingerprint.update(serde_json::to_vec(&(&r.relative, &r.hash))?);
    }
    let token = format!("{:x}", fingerprint.finalize());
    if matches!(req.action, Operation::PlanDelete) {
        return Ok(
            json!({"token":token,"paths":[],"remaining":0,"fileCount":rows.len(),"sessions":rows.iter().map(|r|&r.session).collect::<Vec<_>>()}),
        );
    }
    if req.token.as_deref() != Some(&token) {
        return Err("会话内容已变化，请重新核对删除范围。".into());
    }
    let count = rows.len();
    // Phase 1: Atomically move EVERY target file into reversible trash staging first.
    // If any file is locked or fails, immediately roll back all previously moved items so no half-deleted state remains.
    let base_nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let mut staged: Vec<(PathBuf, PathBuf, String)> = Vec::with_capacity(rows.len());
    for (idx, r) in rows.into_iter().enumerate() {
        let tag = unique_trash_tag(base_nanos, idx);
        let target = r.path.with_file_name(format!(
            "{}{MARKER}{tag}",
            r.path
                .file_name()
                .ok_or("Invalid filename")?
                .to_string_lossy()
        ));
        if target.exists() {
            let rb = rollback_staged(&staged);
            return Err(if rb.is_empty() {
                "回收站目标已存在，已自动撤销全部更改。".into()
            } else {
                format!("回收站目标已存在，部分回滚失败：{}", rb.join("; ")).into()
            });
        }
        if let Err(err) = fs::rename(&r.path, &target) {
            let rb = rollback_staged(&staged);
            return Err(if rb.is_empty() {
                format!(
                    "无法移入回收站（{}：{err}），已自动回滚其余 {} 条会话，原文件均未变动。",
                    r.relative.display(),
                    staged.len()
                )
                .into()
            } else {
                format!(
                    "无法移入回收站（{}：{err}），且部分条目未能自动回滚（仍在回收站）：{}",
                    r.relative.display(),
                    rb.join("; ")
                )
                .into()
            });
        }
        staged.push((r.path, target, r.hash));
    }

    // Phase 2 (Permanent delete only): Verify EVERY staged file's hash BEFORE permanently removing any file.
    if req.permanent {
        for (_, target, expected_hash) in &staged {
            let matches = digest(target).is_ok_and(|h| h == *expected_hash);
            if !matches {
                let rb = rollback_staged(&staged);
                return Err(if rb.is_empty() {
                    "会话在清理期间发生变化，已自动撤销并恢复全部原文件。".into()
                } else {
                    format!(
                        "会话在清理期间发生变化，已停止永久删除并保留至回收站：{}",
                        rb.join("; ")
                    )
                    .into()
                });
            }
        }
        let mut removed = 0usize;
        for (_, target, _) in &staged {
            if let Err(err) = fs::remove_file(target) {
                return Err(format!(
                    "永久删除中途失败（已删除 {removed}/{}，失败文件已保留在回收站：{}：{err}）",
                    staged.len(),
                    target.display()
                )
                .into());
            }
            removed += 1;
        }
    }
    Ok(json!({"count":count,"affectedIds":found}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "synthetic file plan benchmark"]
    fn benchmark_native_file_scopes() {
        let dir = std::env::temp_dir().join(format!("prism-native-scope-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        for (provider, folder) in [("claude-code","projects/p"), ("gemini-cli", "p/chats")] {
            let root = dir.join(provider);
            let source = root.join(folder);
            fs::create_dir_all(&source).unwrap();
            let content = "message ".repeat(256);
            for i in 0..100 {
                let id = format!("session-{i}");
                let msg = json!({"sessionId":id,"type":"user","content":content,"message":{"content":"test"}});
                if provider == "claude-code" {
                    fs::write(source.join(format!("{id}.jsonl")), format!("{msg}\n").repeat(120)).unwrap();
                } else {
                    fs::write(source.join(format!("{id}.json")), json!({"sessionId":id,"messages":vec![msg;120]}).to_string()).unwrap();
                }
            }
            let req: OperationRequest = serde_json::from_value(json!({
                "provider":provider,"action":"planDelete","language":"en","home":root,"ids":["session-0"]
            })).unwrap();
            let mut times = Vec::new();
            for i in 0..6 {
                let start = std::time::Instant::now();
                let plan = operate(&req).unwrap();
                let elapsed = start.elapsed();
                if i == 0 {
                    eprintln!("{provider}: cold {elapsed:?}");
                } else {
                    times.push(elapsed);
                }
                assert_eq!(plan["sessions"][0]["id"], "session-0");
            }
            times.sort();
            eprintln!("{provider}: hot median {:?}", times[2]);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    fn record(name: String, batch: &str) -> TrashRecord {
        TrashRecord {
            id: name.clone(),
            path: name.clone().into(),
            trash_path: name.clone().into(),
            original: name.into(),
            batch_id: batch.into(),
        }
    }

    #[test]
    fn claude_groups_keep_project_and_batch_boundaries() {
        let groups = group_trash_entries("claude-code", vec![
            record("projects/a/s.jsonl".into(), "b"),
            record("projects/a/s/subagents/agent-1.jsonl".into(), "b"),
            record("projects/a/s/subagents/agent-2.jsonl".into(), "older"),
            record("projects/ab/s/subagents/agent-3.jsonl".into(), "b"),
        ]);
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0].members.len(), 2);
        assert!(groups[0].members[1].original.ends_with("agent-1.jsonl"));
        assert_eq!(groups[0].other_related_in_trash, 1);
        assert_eq!(groups[1].other_related_in_trash, 2);
        assert_eq!(groups[2].other_related_in_trash, 0);
    }

    #[test]
    #[ignore = "synthetic native batch benchmark"]
    fn benchmark_native_batch_groups() {
        let mut times = Vec::new();
        for _ in 0..3 {
            let mut records = Vec::new();
            for i in 0..1000 {
                for name in [format!("projects/p/{i}.jsonl"), format!("projects/p/{i}/subagents/agent-1.jsonl")] {
                    records.push(record(name, "b"));
                }
            }
            let start = std::time::Instant::now();
            let groups = group_trash_entries("claude-code", records);
            times.push(start.elapsed());
            assert_eq!(groups.len(), 1000);
            assert!(groups.iter().all(|g| g.members.len() == 2));
        }
        times.sort();
        eprintln!("Claude grouping median {:?}", times[1]);
    }

    #[test]
    fn interrupted_trash_members_keep_batch_identity_and_restore_on_retry() {
        let root = std::env::temp_dir().join(format!("prism-stage-recovery-{}", std::process::id()));
        let project = root.join("projects/review");
        let subdir = project.join("main/subagents");
        fs::create_dir_all(&subdir).unwrap();
        let main = project.join("main.jsonl");
        let child = subdir.join("agent-child.jsonl");
        let tag = "1234567890123456789012345678";
        let main_bin = project.join(format!("main.jsonl{MARKER}{tag}0000"));
        let child_bin = subdir.join(format!("agent-child.jsonl{MARKER}{tag}0001"));
        let staged = project.join(format!("main.jsonl{MARKER}{tag}0000.purging-123-456-0"));
        let mut req: OperationRequest = serde_json::from_value(json!({
            "provider":"claude-code", "action":"trash", "language":"en", "home":root
        })).unwrap();
        fs::write(&main_bin, b"parent").unwrap();
        fs::write(&child_bin, b"child").unwrap();
        let original_id = operate(&req).unwrap()["items"][0]["id"].clone();
        // Disk state after a crash during staging in an older build.
        fs::rename(&main_bin, &staged).unwrap();
        let group = &operate(&req).unwrap()["items"][0];
        assert_eq!(group["id"], original_id);
        assert_eq!(group["memberCount"], 2);
        req.id = Some(original_id.as_str().unwrap().to_owned());
        req.action = Operation::Restore;
        fs::write(&main, b"replacement").unwrap();
        assert!(operate(&req).is_err());
        assert_eq!(fs::read(&main).unwrap(), b"replacement");
        assert!(staged.exists() && child_bin.exists());
        fs::remove_file(&main).unwrap();
        // The previous restore may also have already linked one live file.
        fs::hard_link(&staged, &main).unwrap();
        assert_eq!(operate(&req).unwrap()["count"], 2);
        assert_eq!(fs::read(main).unwrap(), b"parent");
        assert_eq!(fs::read(child).unwrap(), b"child");
        req.action = Operation::Trash;
        assert_eq!(operate(&req).unwrap()["items"], json!([]));
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn same_stamp_edits_and_late_subagents_invalidate_cached_delete_plans() {
        let dir = std::env::temp_dir().join(format!("prism-headers-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        for (provider, rel, before) in [
            ("claude-code", "projects/p/s.jsonl", r#"{"sessionId":"s","type":"user","message":{"content":"old"}}"#),
            ("gemini-cli", "p/chats/session-s.json", r#"{"sessionId":"s","messages":[{"type":"user","content":"old"}]}"#),
            ("gemini-cli", "p/chats/session-s.jsonl", r#"{"$set":{"sessionId":"s","messages":[{"type":"user","content":"old"}]}}"#),
        ] {
            let root = dir.join(provider);
            let path = root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, before).unwrap();
            let time = fs::metadata(&path).unwrap().modified().unwrap();
            let mut req: OperationRequest = serde_json::from_value(json!({
                "provider":provider,"action":"planDelete","language":"en","home":root,"ids":["s"]
            })).unwrap();
            let plan = operate(&req).unwrap();
            assert_eq!(plan["sessions"][0]["title"], "old");
            req.token = plan["token"].as_str().map(String::from);
            fs::write(&path, before.replace("old", "new")).unwrap();
            fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
            req.action = Operation::Delete;
            assert!(operate(&req).is_err());
            assert!(path.exists());
            req.action = Operation::PlanDelete;
            let updated = operate(&req).unwrap();
            assert_eq!(updated["sessions"][0]["title"], "new");
            if provider == "claude-code" {
                req.token = updated["token"].as_str().map(String::from);
                let child = root.join("projects/p/s/subagents/agent-a.jsonl");
                fs::create_dir_all(child.parent().unwrap()).unwrap();
                fs::write(&child, before).unwrap();
                req.action = Operation::Delete;
                assert!(operate(&req).is_err());
                assert!(path.exists() && child.exists());
            }
            fs::remove_dir_all(root).unwrap();
        }
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn stale_plan_and_restore_conflict_leave_the_transcript_intact() {
        let root = std::env::temp_dir().join(format!("prism-trash-test-{}", std::process::id()));
        let p = root.join("project/chats/session-test.json");
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        let raw = b"{\"sessionId\":\"s\",\"messages\":[]}";
        fs::write(&p, raw).unwrap();
        let mut req:OperationRequest=serde_json::from_value(json!({"action":"planDelete","provider":"gemini-cli","language":"en","home":root,"ids":["s"]})).unwrap();
        req.token = operate(&req).unwrap()["token"].as_str().map(String::from);
        fs::write(&p, [raw.as_slice(), b" "].concat()).unwrap();
        req.action = Operation::Delete;
        assert!(operate(&req).is_err());
        assert!(p.exists());
        req.action = Operation::PlanDelete;
        req.token = operate(&req).unwrap()["token"].as_str().map(String::from);
        req.action = Operation::Delete;
        operate(&req).unwrap();
        assert!(!p.exists());
        req.action = Operation::Trash;
        req.id = operate(&req).unwrap()["items"][0]["id"]
            .as_str()
            .map(String::from);
        req.action = Operation::Restore;
        fs::write(&p, "new").unwrap();
        assert!(operate(&req).is_err());
        assert_eq!(fs::read(&p).unwrap(), b"new");
        fs::remove_file(&p).unwrap();
        operate(&req).unwrap();
        assert_eq!(fs::read(&p).unwrap(), [raw.as_slice(), b" "].concat());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn batch_delete_rolls_back_all_moved_files_when_second_file_is_locked() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = std::env::temp_dir().join(format!(
            "prism-trash-atomic-{}-{}",
            std::process::id(),
            crate::telemetry::now_ms()
        ));
        let proj = root.join("projects/-demo");
        fs::create_dir_all(&proj).unwrap();
        let p1 = proj.join("s1.jsonl");
        let p2 = proj.join("s2.jsonl");
        let raw1 = "{\"type\":\"user\",\"sessionId\":\"s1\",\"cwd\":\"demo\",\"message\":{\"content\":\"first\"}}\n";
        let raw2 = "{\"type\":\"user\",\"sessionId\":\"s2\",\"cwd\":\"demo\",\"message\":{\"content\":\"second\"}}\n";
        fs::write(&p1, raw1).unwrap();
        fs::write(&p2, raw2).unwrap();

        let mut req: OperationRequest = serde_json::from_value(json!({
            "action": "planDelete",
            "provider": "claude-code",
            "language": "zh",
            "home": root,
            "ids": ["s1", "s2"]
        }))
        .unwrap();
        req.token = operate(&req).unwrap()["token"].as_str().map(String::from);

        // Hold an exclusive Windows file lock on s2 so Phase 1 succeeds on s1 and fails on s2.
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&p2)
            .unwrap();

        // 1. Non-permanent batch trash fails and MUST roll back s1 completely!
        req.action = Operation::Delete;
        req.permanent = false;
        assert!(operate(&req).is_err());
        assert!(p1.is_file(), "s1 must be rolled back to its original path");
        assert!(p2.is_file(), "s2 must remain intact");
        assert_eq!(fs::read_to_string(&p1).unwrap(), raw1);
        let trash_leftovers: Vec<_> = fs::read_dir(&proj)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(MARKER))
            .collect();
        assert!(trash_leftovers.is_empty(), "zero orphan trash markers may remain");

        // 2. Permanent batch delete while s2 is locked MUST also roll back s1 without deleting it!
        req.permanent = true;
        assert!(operate(&req).is_err());
        assert!(p1.is_file(), "permanent delete failure must not remove s1");
        assert_eq!(fs::read_to_string(&p1).unwrap(), raw1);

        // 3. Release lock -> retry moves BOTH files cleanly to trash with unique markers!
        drop(lock);
        req.permanent = false;
        let ok = operate(&req).unwrap();
        assert_eq!(ok["count"], 2);
        assert!(!p1.exists());
        assert!(!p2.exists());
        req.action = Operation::Trash;
        assert_eq!(operate(&req).unwrap()["items"].as_array().unwrap().len(), 2);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn claude_trashed_tree_restores_parent_and_all_subagents_atomically() {
        let root = std::env::temp_dir().join(format!(
            "prism-claude-trash-tree-{}-{}",
            std::process::id(),
            crate::telemetry::now_ms()
        ));
        let proj = root.join("projects/-demo");
        let subs = proj.join("parent-1/subagents");
        fs::create_dir_all(&subs).unwrap();
        let main_file = proj.join("parent-1.jsonl");
        let sub1 = subs.join("agent-1.jsonl");
        let sub2 = subs.join("agent-2.jsonl");
        fs::write(
            &main_file,
            "{\"type\":\"user\",\"sessionId\":\"parent-1\",\"cwd\":\"demo\",\"message\":{\"content\":\"root\"}}\n",
        )
        .unwrap();
        fs::write(
            &sub1,
            "{\"type\":\"user\",\"sessionId\":\"parent-1\",\"isSidechain\":true,\"cwd\":\"demo\",\"message\":{\"content\":\"s1\"}}\n",
        )
        .unwrap();
        fs::write(
            &sub2,
            "{\"type\":\"user\",\"sessionId\":\"parent-1\",\"isSidechain\":true,\"cwd\":\"demo\",\"message\":{\"content\":\"s2\"}}\n",
        )
        .unwrap();

        let mut req: OperationRequest = serde_json::from_value(json!({
            "action": "planDelete",
            "provider": "claude-code",
            "language": "zh",
            "home": root,
            "ids": ["parent-1"]
        }))
        .unwrap();
        let plan = operate(&req).unwrap();
        assert_eq!(plan["sessions"].as_array().unwrap().len(), 3);
        req.token = plan["token"].as_str().map(String::from);
        req.action = Operation::Delete;
        assert_eq!(operate(&req).unwrap()["count"], 3);
        assert!(!main_file.exists() && !sub1.exists() && !sub2.exists());

        // Trash groups the deleted tree into 1 entry with memberCount == 3.
        req.action = Operation::Trash;
        let trash = operate(&req).unwrap();
        let items = trash["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["memberCount"], 3);
        assert!(items[0]["title"].as_str().unwrap().contains("2 条关联子代理"));
        let tree_id = items[0]["id"].as_str().unwrap().to_string();

        // Conflict on one child blocks the ENTIRE tree restore atomically (main is NOT half-restored!).
        fs::write(&sub2, "conflict").unwrap();
        req.action = Operation::Restore;
        req.id = Some(tree_id.clone());
        assert!(operate(&req).is_err());
        assert!(!main_file.exists());
        assert!(!sub1.exists());
        fs::remove_file(&sub2).unwrap();

        // Clean restore brings back parent + BOTH subagents atomically and empties trash!
        let restored = operate(&req).unwrap();
        assert_eq!(restored["count"], 3);
        assert!(main_file.is_file() && sub1.is_file() && sub2.is_file());
        req.action = Operation::Trash;
        assert!(operate(&req).unwrap()["items"].as_array().unwrap().is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn claude_trash_group_purge_and_restore_roll_back_atomically_when_subagent_is_locked() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = std::env::temp_dir().join(format!(
            "prism-claude-purge-lock-{}-{}",
            std::process::id(),
            crate::telemetry::now_ms()
        ));
        let proj = root.join("projects/-demo");
        let subs = proj.join("parent-lock/subagents");
        fs::create_dir_all(&subs).unwrap();
        let main_file = proj.join("parent-lock.jsonl");
        let sub1 = subs.join("agent-1.jsonl");
        let sub2 = subs.join("agent-2.jsonl");
        fs::write(
            &main_file,
            "{\"type\":\"user\",\"sessionId\":\"parent-lock\",\"cwd\":\"demo\",\"message\":{\"content\":\"root\"}}\n",
        )
        .unwrap();
        fs::write(
            &sub1,
            "{\"type\":\"user\",\"sessionId\":\"parent-lock\",\"isSidechain\":true,\"cwd\":\"demo\",\"message\":{\"content\":\"s1\"}}\n",
        )
        .unwrap();
        fs::write(
            &sub2,
            "{\"type\":\"user\",\"sessionId\":\"parent-lock\",\"isSidechain\":true,\"cwd\":\"demo\",\"message\":{\"content\":\"s2\"}}\n",
        )
        .unwrap();

        let mut req: OperationRequest = serde_json::from_value(json!({
            "action": "planDelete",
            "provider": "claude-code",
            "language": "zh",
            "home": root,
            "ids": ["parent-lock"]
        }))
        .unwrap();
        req.token = operate(&req).unwrap()["token"].as_str().map(String::from);
        req.action = Operation::Delete;
        assert_eq!(operate(&req).unwrap()["count"], 3);

        req.action = Operation::Trash;
        let trash = operate(&req).unwrap();
        let items = trash["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["memberCount"], 3);
        let group_id = items[0]["id"].as_str().unwrap().to_string();

        // Locate trashed subagent #2 on disk and hold an exclusive Windows lock on it.
        let locked_sub2 = fs::read_dir(&subs)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("agent-2.jsonl") && n.contains(MARKER))
            })
            .expect("trashed sub2 must exist");
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&locked_sub2)
            .unwrap();

        // 1. Purge MUST fail atomically and leave the ENTIRE 3-member group (including main!) intact!
        req.action = Operation::Purge;
        req.id = Some(group_id.clone());
        assert!(operate(&req).is_err());

        req.action = Operation::Trash;
        let after_failed_purge = operate(&req).unwrap();
        let after_items = after_failed_purge["items"].as_array().unwrap();
        assert_eq!(after_items.len(), 1, "group must stay intact as 1 grouped entry");
        assert_eq!(after_items[0]["memberCount"], 3, "main + 2 subagents must all remain in trash");

        // 2. Restore while subagent #2 is locked MUST also fail atomically with zero partial restores!
        req.action = Operation::Restore;
        req.id = Some(group_id.clone());
        assert!(operate(&req).is_err());
        assert!(!main_file.exists() && !sub1.exists() && !sub2.exists());

        // 3. Release lock -> Purge cleanly removes all 3 files and empties trash!
        drop(lock);
        req.action = Operation::Purge;
        req.id = Some(group_id);
        assert_eq!(operate(&req).unwrap()["count"], 3);
        req.action = Operation::Trash;
        assert!(operate(&req).unwrap()["items"].as_array().unwrap().is_empty());

        let _ = fs::remove_dir_all(&root);
    }
}
