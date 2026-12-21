use crate::{
    harnesses::default_home_for, native_export::opencode_dump, Operation, OperationRequest,
};
use rusqlite::{
    params, params_from_iter, types::ValueRef as Sql, Connection, OpenFlags, TransactionBehavior,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const CHILDREN: [(&str, &str); 4] = [
    ("messages", "message"),
    ("parts", "part"),
    ("session_message", "session_message"),
    ("todo", "todo"),
];

fn open(home: &Path, write: bool) -> Result<Connection> {
    let flags = if write {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let c = Connection::open_with_flags(home.join("opencode.db"), flags)?;
    c.busy_timeout(std::time::Duration::from_secs(2))?;
    c.execute_batch("PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF;")?;
    Ok(c)
}
fn exists(c: &Connection, table: &str) -> Result<bool> {
    Ok(c.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
    )?
    .query_row([table], |r| r.get(0))?)
}
fn has(c: &Connection, table: &str, key: &str, id: &str) -> Result<bool> {
    Ok(c.prepare_cached(&format!(
        "SELECT EXISTS(SELECT 1 FROM {table} WHERE {key}=?1)"
    ))?
    .query_row([id], |r| r.get(0))?)
}
fn ident(v: &Value, key: &str) -> Result<String> {
    Ok(v[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("Missing OpenCode identity")?
        .to_owned())
}
fn insert(
    c: &Connection,
    schema: &mut HashMap<&'static str, BTreeSet<String>>,
    table: &'static str,
    row: &Value,
) -> Result<()> {
    let obj = row.as_object().ok_or("Invalid OpenCode row")?;
    // The restore transaction pins the schema. Reuse only the target table's
    // column list; every incoming row still undergoes all field and type checks.
    let allowed = match schema.entry(table) {
        std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
        std::collections::hash_map::Entry::Vacant(entry) => {
            let mut columns = c.prepare_cached("SELECT name FROM pragma_table_info(?1)")?;
            let names = columns
                .query_map([table], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<_>>()?;
            entry.insert(names)
        }
    };
    let mut names = Vec::with_capacity(obj.len());
    let mut values = Vec::with_capacity(obj.len());
    for (k, v) in obj {
        if !allowed.contains(k) || !k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err(format!("目标数据库不支持字段 {table}.{k}").into());
        }
        names.push(format!("\"{k}\""));
        values.push(match v {
            Value::Null => Sql::Null,
            Value::String(s) => Sql::Text(s.as_bytes()),
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    Sql::Integer(i)
                } else {
                    Sql::Real(n.as_f64().ok_or("Invalid number")?)
                }
            }
            _ => return Err("Expected SQLite scalar".into()),
        });
    }
    let slots = vec!["?"; names.len()].join(",");
    c.prepare_cached(&format!(
        "INSERT INTO {table} ({}) VALUES ({slots})",
        names.join(",")
    ))?
    .execute(params_from_iter(
        values
            .into_iter()
            .map(rusqlite::types::ToSqlOutput::Borrowed),
    ))?;
    Ok(())
}
fn normalized(mut d: Value) -> Value {
    d.as_object_mut().unwrap().remove("project");
    for (key, _) in CHILDREN {
        if let Some(rows) = d[key].as_array_mut() {
            rows.sort_by_cached_key(Value::to_string);
        } else {
            d[key] = Value::Array(Vec::new());
        }
    }
    d
}
// Event logs can contain superseded messages. Keep them local to trash and
// the scope token, never in portable packages or their import path.
fn validate_events(id: &str, head: &Value, events: &[Value]) -> Result<()> {
    if head["aggregate_id"] != id || !head["owner_id"].is_null() {
        return Err("OpenCode 事件存在同步归属或会话冲突，请在原客户端管理。".into());
    }
    if events.is_empty() || head["seq"].as_u64() != Some(events.len() as u64 - 1) {
        return Err("OpenCode 事件序列不完整，请在原客户端管理。".into());
    }
    for (seq, event) in events.iter().enumerate() {
        if event["aggregate_id"] != id
            || event["seq"].as_u64() != Some(seq as u64)
            || serde_json::from_str::<Value>(event["data"].as_str().ok_or("Invalid event")?)?
                ["sessionID"]
                != id
        {
            return Err("OpenCode 事件归属或顺序异常，已停止操作。".into());
        }
    }
    Ok(())
}

fn local_dump(c: &Connection, id: &str) -> Result<Value> {
    use crate::native_export::rows;
    let mut dump = opencode_dump(c, id)?;
    let mut heads = if exists(c, "event_sequence")? {
        rows(c, "SELECT * FROM event_sequence WHERE aggregate_id=?1", id)?
    } else {
        Vec::new()
    };
    let events = if exists(c, "event")? {
        rows(
            c,
            "SELECT * FROM event WHERE aggregate_id=?1 ORDER BY seq",
            id,
        )?
    } else {
        Vec::new()
    };
    if heads.is_empty() && events.is_empty() {
        return Ok(dump);
    }
    if heads.len() != 1 {
        return Err("OpenCode 事件序列缺失或重复，已停止操作。".into());
    }
    let head = heads.pop().unwrap();
    validate_events(id, &head, &events)?;
    dump["event_sequence"] = head;
    dump["events"] = events.into();
    Ok(dump)
}

fn restore(c: &Connection, dumps: &[Value]) -> Result<usize> {
    // Order ancestors before descendants so foreign keys on session(parent_id) always succeed on empty DBs.
    let mut by_id = std::collections::HashMap::<String, usize>::new();
    for (idx, d) in dumps.iter().enumerate() {
        let id = ident(&d["session"], "id")?;
        if by_id.insert(id, idx).is_some() {
            return Err("Duplicate session in package".into());
        }
    }
    let depth_of = |start: usize| -> usize {
        let mut depth = 0usize;
        let mut cur = dumps[start]["session"]["parent_id"].as_str();
        while let Some(pid) = cur {
            if depth >= dumps.len() {
                break;
            }
            let Some(&pidx) = by_id.get(pid) else {
                break;
            };
            depth += 1;
            cur = dumps[pidx]["session"]["parent_id"].as_str();
        }
        depth
    };
    let mut order: Vec<usize> = (0..dumps.len()).collect();
    order.sort_by_key(|&i| (depth_of(i), i));

    let mut schema = HashMap::new();
    let mut pending = Vec::new();
    let mut seen = BTreeSet::new();
    for idx in order {
        let d = &dumps[idx];
        let session = &d["session"];
        let id = ident(session, "id")?;
        if !seen.insert(id.clone()) {
            return Err("Duplicate session in package".into());
        }
        let project = ident(session, "project_id")?;
        let p = d["project"]
            .as_array()
            .filter(|a| a.len() == 1)
            .and_then(|a| a.first())
            .ok_or("Missing project")?;
        if p["id"] != project {
            return Err("Project mismatch".into());
        }
        if !has(c, "project", "id", &project)? {
            // Do not install executable project hooks from a conversation package.
            if p["commands"]
                .as_str()
                .is_some_and(|s| !matches!(s.trim(), "" | "{}" | "null"))
            {
                return Err("请先用 OpenCode 创建含自定义命令的项目".into());
            }
            insert(c, &mut schema, "project", p)?;
        } else {
            let path: Option<String> = c
                .prepare_cached("SELECT worktree FROM project WHERE id=?1")?
                .query_row([&project], |r| r.get(0))?;
            if p["worktree"].as_str() != path.as_deref() {
                return Err("目标项目路径冲突".into());
            }
        }
        if let Some(w) = session["workspace_id"].as_str() {
            if !has(c, "workspace", "id", w)? {
                return Err("目标缺少原工作区".into());
            }
        }
        if has(c, "session", "id", &id)? {
            let existing = if d.get("event_sequence").is_some() || d.get("events").is_some() {
                local_dump(c, &id)?
            } else {
                opencode_dump(c, &id)?
            };
            if normalized(existing) != normalized(d.clone()) {
                return Err(format!("同 ID 会话内容冲突：{id}").into());
            }
            continue;
        }
        for table in ["event_sequence", "event"] {
            if exists(c, table)? && has(c, table, "aggregate_id", &id)? {
                return Err("目标已有同 ID 的 OpenCode 事件，已停止恢复。".into());
            }
        }
        insert(c, &mut schema, "session", session)?;
        pending.push(d);
    }
    for d in &pending {
        let id = ident(&d["session"], "id")?;
        if let Some(parent) = d["session"]["parent_id"].as_str() {
            if !has(c, "session", "id", parent)? {
                return Err("目标缺少父会话，请一并导入".into());
            }
        }
        let mut messages = BTreeSet::new();
        if d.get("event_sequence").is_some() || d.get("events").is_some() {
            let events = d["events"].as_array().ok_or("Missing OpenCode events")?;
            validate_events(&id, &d["event_sequence"], events)?;
            insert(c, &mut schema, "event_sequence", &d["event_sequence"])?;
            for event in events {
                insert(c, &mut schema, "event", event)?;
            }
        }
        for (key, table) in CHILDREN {
            if let Some(rs) = d.get(key) {
                for row in rs.as_array().ok_or("Invalid session rows")? {
                    if row["session_id"] != id {
                        return Err("Session row owner mismatch".into());
                    }
                    if table == "message" {
                        messages.insert(ident(row, "id")?);
                    }
                    if table == "part" && !messages.contains(&ident(row, "message_id")?) {
                        return Err("Part refers to another message".into());
                    }
                    insert(c, &mut schema, table, row)?;
                }
            }
        }
    }
    Ok(pending.len())
}
pub(crate) fn import(home: &Path, dumps: &[Value], apply: bool) -> Result<Value> {
    if dumps
        .iter()
        .any(|d| d.get("events").is_some() || d.get("event_sequence").is_some())
    {
        return Err("Portable packages cannot install OpenCode event logs".into());
    }
    let mut c = open(home, true)?;
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let count = restore(&tx, dumps)?;
    if apply {
        tx.commit()?;
    } else {
        tx.rollback()?;
    }
    Ok(
        json!({"count":count,"message":format!("{} 条待写入或已写入，{} 条内容相同。",count,dumps.len()-count)}),
    )
}

const BIN: &str = "prismdeck_trash_v1";
const SCOPE_BATCH: usize = 512;

fn parameter_slots(count: usize) -> String {
    (1..=count)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// Expand selected OpenCode session IDs to include all recursive descendant child sessions,
/// ordered parent-before-child so backup and delete scopes stay 100% identical.
pub(crate) fn expand_family_ids(c: &Connection, ids: &[String]) -> Result<Vec<String>> {
    if ids.is_empty() {
        return Err("请选择会话".into());
    }
    // UNION on identity alone terminates even if a corrupt tree contains a
    // cycle. Including depth in the recursive key would visit it indefinitely.
    let mut parents = HashMap::new();
    for batch in ids.chunks(SCOPE_BATCH) {
        let slots = parameter_slots(batch.len());
        let mut q = c.prepare_cached(&format!(
            "WITH RECURSIVE family(id) AS (
                SELECT id FROM session WHERE id IN ({slots})
                UNION
                SELECT s.id FROM session s JOIN family f ON s.parent_id = f.id
             )
             SELECT s.id, s.parent_id FROM session s JOIN family f ON s.id=f.id"
        ))?;
        for row in q.query_map(params_from_iter(batch), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })? {
            let (id, parent) = row?;
            parents.insert(id, parent);
        }
    }
    let seeds: BTreeSet<_> = ids.iter().map(String::as_str).collect();
    if seeds.iter().any(|&id| !parents.contains_key(id)) {
        return Err("会话列表已变化".into());
    }
    // Traverse from natural roots to verify acyclicity. Reset depth at each
    // explicit selection to preserve the previous MIN(depth), id ordering.
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut ordered: Vec<(usize, &str)> = Vec::with_capacity(parents.len());
    for (id, parent) in &parents {
        if let Some(pid) = parent.as_deref().filter(|p| parents.contains_key(*p)) {
            children.entry(pid).or_default().push(id);
        } else if seeds.contains(id.as_str()) {
            ordered.push((0, id));
        } else {
            return Err("会话关联已变化".into());
        }
    }
    let mut cursor = 0;
    while cursor < ordered.len() {
        let (depth, id) = ordered[cursor];
        cursor += 1;
        if let Some(descendants) = children.remove(id) {
            for child in descendants {
                ordered.push((if seeds.contains(child) { 0 } else { depth + 1 }, child));
            }
        }
    }
    if ordered.len() != parents.len() {
        return Err("OpenCode 会话存在循环父子关系，已停止操作。".into());
    }
    ordered.sort_unstable();
    Ok(ordered.into_iter().map(|(_, id)| id.to_owned()).collect())
}

struct Selection {
    sessions: Vec<Value>,
    payload: String,
}

fn selected(c: &Connection, ids: &[String]) -> Result<Selection> {
    let set = expand_family_ids(c, ids)?;
    // All sessions in this preview/delete share the same SQLite snapshot.
    check_delete_schema(c)?;
    // The two-sided ownership check joins parts to messages. Do this once per
    // bounded batch instead of rescanning the entire database for every child.
    for batch in set.chunks(SCOPE_BATCH) {
        let slots = parameter_slots(batch.len());
        for (table, col) in [
            ("session_share", "session_id"),
            ("session_input", "session_id"),
            ("session_context_epoch", "session_id"),
        ] {
            if exists(c, table)?
                && c.query_row(
                    &format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE {col} IN ({slots}))"),
                    params_from_iter(batch),
                    |r| r.get::<_, bool>(0),
                )?
            {
                return Err(format!("该会话含 {table} 扩展状态，请在 OpenCode 中管理。").into());
            }
        }
        let mismatch: bool = c.query_row(
            &format!(
                "SELECT EXISTS(
                SELECT 1 FROM part p LEFT JOIN message m ON m.id=p.message_id
                WHERE p.session_id IS NOT m.session_id
                  AND (m.session_id IN ({slots}) OR p.session_id IN ({slots})))"
            ),
            params_from_iter(batch),
            |r| r.get(0),
        )?;
        if mismatch {
            return Err("Message ownership conflict".into());
        }
    }

    // Retain only the preview rows and the exact serialized trash payload. Free
    // each full transcript before loading the next, including during previews.
    let mut sessions = Vec::with_capacity(set.len());
    let mut payload = vec![b'['];
    for id in set {
        let dump = local_dump(c, &id)?;
        if !sessions.is_empty() {
            payload.push(b',');
        }
        serde_json::to_writer(&mut payload, &dump)?;
        let s = &dump["session"];
        sessions
            .push(json!({"id":s["id"],"title":s["title"],"subagent":s["parent_id"].is_string()}));
    }
    payload.push(b']');
    Ok(Selection {
        sessions,
        payload: String::from_utf8(payload)?,
    })
}

// Reject dependent rows from newer schemas rather than silently cascading them.
fn check_delete_schema(c: &Connection) -> Result<()> {
    if exists(c, "event")? && c.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_list('event')
         WHERE lower([table]) IN ('event_sequence','session','message','part','todo','session_message','event')
         AND NOT ([table]='event_sequence' AND [from]='aggregate_id' AND [to] IS 'aggregate_id'))",
        [], |r| r.get::<_,bool>(0))? {
        return Err("未知 OpenCode 事件关联，已停止删除".into());
    }
    let mut q=c.prepare("SELECT m.name FROM sqlite_master m JOIN pragma_foreign_key_list(m.name) f WHERE m.type='table' AND f.\"table\"=?1")?;
    for (parent, allowed) in [
        (
            "session",
            &[
                "session",
                "message",
                "session_message",
                "todo",
                "part",
                "session_share",
                "session_input",
                "session_context_epoch",
            ][..],
        ),
        ("message", &["part"][..]),
        ("part", &[][..]),
        ("todo", &[][..]),
        ("session_message", &[][..]),
        ("event_sequence", &["event"][..]),
        ("event", &[][..]),
    ] {
        for child in q.query_map([parent], |r| r.get::<_, String>(0))? {
            if !allowed.contains(&child?.as_str()) {
                return Err("未知 OpenCode 关联表，已停止删除".into());
            }
        }
    }
    Ok(())
}

pub(crate) fn operate(req: &OperationRequest) -> Result<Value> {
    let home = req
        .home
        .as_ref()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_home_for("opencode"));
    let write = !matches!(req.action, Operation::Trash | Operation::PlanDelete);
    if matches!(req.action, Operation::Trash) && !home.join("opencode.db").exists() {
        return Ok(json!({"items":[]}));
    }
    let mut c = open(&home, write)?;
    let tx = c.transaction_with_behavior(if write {
        TransactionBehavior::Immediate
    } else {
        TransactionBehavior::Deferred
    })?;
    let result = match req.action {
        Operation::Trash => {
            let mut items = Vec::new();
            if exists(&tx, BIN)? {
                let mut q = tx.prepare(
                    "SELECT id,title,created,bytes FROM prismdeck_trash_v1 ORDER BY created DESC",
                )?;
                for row in q.query_map([],|r|Ok(json!({"id":r.get::<_,String>(0)?,"title":r.get::<_,String>(1)?,"deleted":r.get::<_,String>(2)?,"bytes":r.get::<_,i64>(3)?,"path":"","projectHandled":true})))?{items.push(row?);}
            }
            json!({"items":items})
        }
        Operation::Restore | Operation::Purge => {
            let id = req.id.as_deref().ok_or("Missing trash ID")?;
            if matches!(req.action, Operation::Restore) {
                let raw: String = tx.query_row(
                    "SELECT payload FROM prismdeck_trash_v1 WHERE id=?1",
                    [id],
                    |r| r.get(0),
                )?;
                restore(&tx, &serde_json::from_str::<Vec<Value>>(&raw)?)?;
            }
            if tx.execute("DELETE FROM prismdeck_trash_v1 WHERE id=?1", [id])? != 1 {
                return Err("回收站记录已变化".into());
            }
            json!({"count":1})
        }
        Operation::PlanDelete | Operation::Delete => {
            if req.project_mode.as_deref().is_some_and(|m| m != "none") {
                return Err("仅支持会话清理".into());
            }
            let Selection { sessions, payload } =
                selected(&tx, req.ids.as_deref().unwrap_or_default())?;
            let mut hash = Sha256::new();
            serde_json::to_writer(&mut hash, &(&home, req.permanent, &payload))?;
            let token = format!("{:x}", hash.finalize());
            if matches!(req.action, Operation::PlanDelete) {
                json!({"token":token,"sessions":sessions,"paths":[],"remaining":0})
            } else {
                if req.token.as_deref() != Some(&token) {
                    return Err("会话已变化，请重新预览".into());
                }
                if !req.permanent {
                    tx.execute_batch("CREATE TABLE IF NOT EXISTS prismdeck_trash_v1(id TEXT PRIMARY KEY,title TEXT NOT NULL,created TEXT NOT NULL,bytes INTEGER NOT NULL,payload TEXT NOT NULL)")?;
                    tx.execute("INSERT INTO prismdeck_trash_v1 VALUES(lower(hex(randomblob(16))),?1,?2,?3,?4)",params![sessions[0]["title"].as_str().unwrap_or("OpenCode"),chrono::Local::now().to_rfc3339(),payload.len(),payload])?;
                }
                let mut child_tables = Vec::new();
                for table in ["event", "event_sequence"] {
                    if exists(&tx, table)? {
                        child_tables.push(
                            tx.prepare(&format!("DELETE FROM {table} WHERE aggregate_id=?1"))?,
                        );
                    }
                }
                for table in ["part", "message", "todo", "session_message"] {
                    if exists(&tx, table)? {
                        child_tables
                            .push(tx.prepare(&format!("DELETE FROM {table} WHERE session_id=?1"))?);
                    }
                }
                let mut remove_session = tx.prepare("DELETE FROM session WHERE id=?1")?;
                let mut ids = Vec::with_capacity(sessions.len());
                for s in sessions {
                    let id = ident(&s, "id")?;
                    for child in &mut child_tables {
                        child.execute([&id])?;
                    }
                    remove_session.execute([&id])?;
                    ids.push(id);
                }
                json!({"count":ids.len(),"affectedIds":ids})
            }
        }
        _ => return Err("Unsupported operation".into()),
    };
    tx.commit()?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_events_follow_the_family_and_invalidate_stale_plans() {
        let dir = std::env::temp_dir().join(format!("prism-oc-events-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let c = Connection::open(dir.join("opencode.db")).unwrap();
        c.execute_batch(r#"CREATE TABLE project(id TEXT PRIMARY KEY, worktree TEXT);
            CREATE TABLE session(id TEXT PRIMARY KEY,project_id TEXT,parent_id TEXT,title TEXT);
            CREATE TABLE message(id TEXT PRIMARY KEY,session_id TEXT,time_created INTEGER);
            CREATE TABLE part(id TEXT PRIMARY KEY,session_id TEXT,message_id TEXT,time_created INTEGER);
            CREATE TABLE event_sequence(aggregate_id TEXT PRIMARY KEY,seq INTEGER NOT NULL,owner_id TEXT);
            CREATE TABLE event(id TEXT PRIMARY KEY,aggregate_id TEXT NOT NULL REFERENCES event_sequence(aggregate_id) ON DELETE CASCADE,seq INTEGER NOT NULL,type TEXT NOT NULL,data TEXT NOT NULL, UNIQUE(aggregate_id,seq));
            INSERT INTO project VALUES('p','work');
            INSERT INTO session VALUES ('a','p',NULL,'A'),('b','p','a','B'),('c','p',NULL,'C');
            INSERT INTO event_sequence VALUES('a',0,NULL),('b',0,NULL),('c',0,'remote');
            INSERT INTO event VALUES ('x','a',0,'session.created.1','{"sessionID":"a"}'),
              ('y','b',0,'session.created.1','{"sessionID":"b"}'),('z','c',0,'session.created.1','{"sessionID":"c"}');"#).unwrap();
        assert!(selected(&c, &["c".into()]).is_err());
        assert!(import(&dir, &[local_dump(&c, "a").unwrap()], true).is_err());
        let mut r:OperationRequest=serde_json::from_value(json!({"provider":"opencode","action":"planDelete","language":"en","home":dir,"ids":["a"]})).unwrap();
        r.token = operate(&r).unwrap()["token"].as_str().map(String::from);
        r.action = Operation::Delete;
        c.execute_batch(r#"UPDATE event SET data='{"sessionID":"a"}' WHERE id='y';"#)
            .unwrap();
        assert!(operate(&r).is_err());
        c.execute_batch(r#"UPDATE event SET data='{"sessionID":"b","changed":1}' WHERE id='y';"#)
            .unwrap();
        assert!(operate(&r).is_err());
        let original = selected(&c, &["a".into()]).unwrap().payload;
        for permanent in [false, true] {
            r.permanent = permanent;
            r.action = Operation::PlanDelete;
            r.token = operate(&r).unwrap()["token"].as_str().map(String::from);
            r.action = Operation::Delete;
            assert_eq!(operate(&r).unwrap()["count"], 2);
            for table in ["event", "event_sequence"] {
                for id in ["a", "b", "c"] {
                    assert_eq!(has(&c, table, "aggregate_id", id).unwrap(), id == "c");
                }
            }
            r.action = Operation::Trash;
            let items = operate(&r).unwrap()["items"].clone();
            if permanent {
                assert_eq!(items, json!([]));
            } else {
                r.id = items[0]["id"].as_str().map(String::from);
                r.action = Operation::Restore;
                c.execute_batch("INSERT INTO event_sequence VALUES('b',0,'remote')")
                    .unwrap();
                assert!(operate(&r).is_err());
                assert!(!has(&c, "session", "id", "a").unwrap());
                c.execute_batch("DELETE FROM event_sequence WHERE aggregate_id='b'")
                    .unwrap();
                operate(&r).unwrap();
                assert_eq!(selected(&c, &["a".into()]).unwrap().payload, original);
            }
        }
        drop(c);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn overlapping_families_are_deduplicated_and_cycles_are_rejected() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE session(id TEXT PRIMARY KEY,parent_id TEXT);
            INSERT INTO session VALUES ('z',NULL),('a','z'),('b','a'),('x','y'),('y','x');",
        )
        .unwrap();
        assert_eq!(
            expand_family_ids(&c, &["z".into()]).unwrap(),
            ["z", "a", "b"]
        );
        let mut seeds = vec!["z".to_string(); SCOPE_BATCH];
        seeds.push("a".into());
        assert_eq!(expand_family_ids(&c, &seeds).unwrap(), ["a", "z", "b"]);
        assert!(expand_family_ids(&c, &["z".into(), "missing".into()]).is_err());
        assert!(expand_family_ids(&c, &["z".into(), "x".into()]).is_err());
    }

    #[test]
    fn bulk_scope_rejects_cross_session_ownership_and_preserves_the_trash_payload() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE project(id TEXT PRIMARY KEY);
            CREATE TABLE session(id TEXT PRIMARY KEY,project_id TEXT,parent_id TEXT,title TEXT);
            CREATE TABLE message(id TEXT PRIMARY KEY,session_id TEXT,time_created INTEGER);
            CREATE TABLE part(id TEXT PRIMARY KEY,session_id TEXT,message_id TEXT,time_created INTEGER);
            INSERT INTO project VALUES('p');
            INSERT INTO session VALUES('a','p',NULL,'A'),('b','p','a','B'),('c','p',NULL,'C');
            INSERT INTO message VALUES('m','b',1);
            INSERT INTO part VALUES('p','c','m',2);").unwrap();
        let family = vec!["a".into()];
        assert!(selected(&c, &family).is_err());
        assert!(selected(&c, &["c".into()]).is_err());
        assert!(selected(&c, &["a".into(), "c".into()]).is_err());
        c.execute("UPDATE part SET session_id='b'", []).unwrap();
        let original = vec![
            opencode_dump(&c, "a").unwrap(),
            opencode_dump(&c, "b").unwrap(),
        ];
        let result = selected(&c, &family).unwrap();
        assert_eq!(result.payload, serde_json::to_string(&original).unwrap());
        c.execute_batch(
            "CREATE TABLE session_share(session_id TEXT);
                         INSERT INTO session_share VALUES ('b');",
        )
        .unwrap();
        assert!(selected(&c, &family).is_err());
        assert!(selected(&c, &["c".into()]).is_ok());
    }

    #[test]
    #[ignore = "synthetic OpenCode plan and delete benchmark"]
    fn benchmark_opencode_scope() {
        let dir = std::env::temp_dir().join(format!("prism-oc-scope-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let c = Connection::open(dir.join("opencode.db")).unwrap();
        c.execute_batch("CREATE TABLE project(id TEXT PRIMARY KEY,worktree TEXT);
            CREATE TABLE session(id TEXT PRIMARY KEY,project_id TEXT,parent_id TEXT,title TEXT);
            CREATE TABLE message(id TEXT PRIMARY KEY,session_id TEXT,time_created INTEGER,data TEXT);
            CREATE TABLE part(id TEXT PRIMARY KEY,session_id TEXT,message_id TEXT,time_created INTEGER,data TEXT);
            CREATE INDEX parts_session ON part(session_id);
            CREATE INDEX messages_session ON message(session_id);
            INSERT INTO project VALUES('p','work');
            WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<119)
            INSERT INTO session SELECT 's'||i, 'p', CASE WHEN i%2=1 THEN 's'||(i-1) END, 'test' FROM n;
            WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<5999)
            INSERT INTO message SELECT 'm'||i, 's'||(i/50), i, 'hello' FROM n;
            INSERT INTO part SELECT 'p'||id,session_id,id,time_created,'text' FROM message;").unwrap();
        let ids: Vec<_> = (0..120).step_by(2).map(|i| format!("s{i}")).collect();
        let mut req: OperationRequest = serde_json::from_value(json!({
            "provider":"opencode","action":"planDelete","language":"en","home":dir,"ids":ids
        }))
        .unwrap();
        let start = std::time::Instant::now();
        let plan = operate(&req).unwrap();
        let preview = start.elapsed();
        assert_eq!(plan["sessions"].as_array().unwrap().len(), 120);
        req.action = Operation::Delete;
        req.token = plan["token"].as_str().map(String::from);
        let start = std::time::Instant::now();
        let result = operate(&req).unwrap();
        eprintln!("Preview {preview:?}, delete {:?}", start.elapsed());
        assert_eq!(result["count"], 120);
        assert_eq!(
            c.query_row("SELECT COUNT(*) FROM part", [], |r| r.get::<_, usize>(0))
                .unwrap(),
            0
        );
        drop(c);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reusing_table_columns_still_validates_each_row_and_scalar_type() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE message(id TEXT PRIMARY KEY, data TEXT)")
            .unwrap();
        let mut schema = HashMap::new();
        insert(
            &db,
            &mut schema,
            "message",
            &json!({"id":"a","data":"消息"}),
        )
        .unwrap();
        assert!(insert(
            &db,
            &mut schema,
            "message",
            &json!({"id":"b","extra":"unknown"})
        )
        .is_err());
        assert!(insert(&db, &mut schema, "message", &json!({"id":"c","data":[]})).is_err());
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM message", [], |r| r.get::<_, usize>(0))
                .unwrap(),
            1
        );
    }

    #[test]
    #[ignore = "synthetic native batch benchmark"]
    fn benchmark_native_batch_restore() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch("PRAGMA foreign_keys=ON;
            CREATE TABLE project(id TEXT PRIMARY KEY,worktree TEXT);
            CREATE TABLE session(id TEXT PRIMARY KEY,project_id TEXT REFERENCES project(id));
            CREATE TABLE message(id TEXT PRIMARY KEY,session_id TEXT REFERENCES session(id),data TEXT);
            CREATE TABLE part(id TEXT PRIMARY KEY,session_id TEXT REFERENCES session(id),message_id TEXT REFERENCES message(id),data TEXT);").unwrap();
        let docs: Vec<_> = (0..100).map(|s| {
            let id = format!("s-{s}");
            let messages: Vec<_> = (0..100).map(|m| json!({"id":format!("m-{s}-{m}"),"session_id":id,"data":"sample"})).collect();
            let parts: Vec<_> = (0..100).map(|m| json!({"id":format!("p-{s}-{m}"),"session_id":id,"message_id":format!("m-{s}-{m}"),"data":"sample"})).collect();
            json!({"project":[{"id":"p","worktree":"work"}],"session":{"id":id,"project_id":"p"},"messages":messages,"parts":parts})
        }).collect();
        let mut durations = Vec::new();
        for _ in 0..5 {
            let tx = db.transaction().unwrap();
            let start = std::time::Instant::now();
            assert_eq!(restore(&tx, &docs).unwrap(), docs.len());
            durations.push(start.elapsed());
            assert_eq!(
                tx.query_row("SELECT COUNT(*) FROM part", [], |r| r.get::<_, usize>(0))
                    .unwrap(),
                10_000
            );
            tx.rollback().unwrap();
        }
        durations.sort();
        eprintln!("OpenCode restore median {:?}", durations[2]);
    }

    #[test]
    fn import_trash_restore_conflicts_and_purge_are_atomic() {
        let dir = std::env::temp_dir().join(format!("prism-oc-roundtrip-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let c = Connection::open(dir.join("opencode.db")).unwrap();
        c.execute_batch("CREATE TABLE project(id TEXT PRIMARY KEY,worktree TEXT);CREATE TABLE session(id TEXT PRIMARY KEY,project_id TEXT REFERENCES project(id),parent_id TEXT,title TEXT);CREATE TABLE message(id TEXT PRIMARY KEY, session_id TEXT REFERENCES session(id) ON DELETE CASCADE,time_created INTEGER,data TEXT);CREATE TABLE part(id TEXT PRIMARY KEY, session_id TEXT, message_id TEXT REFERENCES message(id) ON DELETE CASCADE,time_created INTEGER,data TEXT);").unwrap();
        let d = json!({"project":[{"id":"p","worktree":"work"}],"session":{"id":"s","project_id":"p","parent_id":null,"title":"test"},"messages":[{"id":"m","session_id":"s","time_created":0,"data":"hello"}],"parts":[{"id":"a","message_id":"m","session_id":"s","time_created":1,"data":"text"}]});
        assert_eq!(import(&dir, &[d.clone()], false).unwrap()["count"], 1);
        assert!(!has(&c, "session", "id", "s").unwrap());
        import(&dir, &[d.clone()], true).unwrap();
        assert_eq!(import(&dir, &[d.clone()], true).unwrap()["count"], 0);
        let mut bad = d.clone();
        bad["session"]["id"] = "bad".into();
        assert!(import(&dir, &[bad], true).is_err());
        assert!(!has(&c, "session", "id", "bad").unwrap());
        c.execute("INSERT INTO session VALUES ('child','p','s','child')", [])
            .unwrap();
        let mut r:OperationRequest=serde_json::from_value(json!({"provider":"opencode","action":"planDelete","language":"en","home":dir,"ids":["s"]})).unwrap();
        let plan = operate(&r).unwrap();
        assert_eq!(plan["sessions"].as_array().unwrap().len(), 2);
        r.token = plan["token"].as_str().map(String::from);
        r.action = Operation::Delete;
        c.execute("UPDATE session SET title='new' WHERE id='s'", [])
            .unwrap();
        assert!(operate(&r).is_err());
        r.action = Operation::PlanDelete;
        r.token = operate(&r).unwrap()["token"].as_str().map(String::from);
        r.action = Operation::Delete;
        operate(&r).unwrap();
        assert!(!has(&c, "part", "id", "a").unwrap());
        r.action = Operation::Trash;
        r.id = operate(&r).unwrap()["items"][0]["id"]
            .as_str()
            .map(String::from);
        c.execute("INSERT INTO session VALUES('s','p',NULL,'different')", [])
            .unwrap();
        r.action = Operation::Restore;
        assert!(operate(&r).is_err());
        assert!(!has(&c, "session", "id", "child").unwrap());
        c.execute("DELETE FROM session WHERE id='s'", []).unwrap();
        operate(&r).unwrap();
        assert!(has(&c, "part", "id", "a").unwrap());
        assert!(has(&c, "session", "id", "child").unwrap());
        r.action = Operation::PlanDelete;
        r.token = operate(&r).unwrap()["token"].as_str().map(String::from);
        r.action = Operation::Delete;
        operate(&r).unwrap();
        r.action = Operation::Trash;
        r.id = operate(&r).unwrap()["items"][0]["id"]
            .as_str()
            .map(String::from);
        r.action = Operation::Purge;
        operate(&r).unwrap();
        r.action = Operation::Trash;
        assert_eq!(operate(&r).unwrap()["items"], json!([]));
        drop(c);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn package_roundtrip_through_desktop_operations() {
        let dir = std::env::temp_dir().join(format!("prism-oc-package-{}", std::process::id()));
        let source = dir.join("src");
        let target = dir.join("dst");
        let ddl="CREATE TABLE project(id TEXT PRIMARY KEY,worktree TEXT,name TEXT);
            CREATE TABLE session(id TEXT PRIMARY KEY,project_id TEXT,parent_id TEXT,directory TEXT,title TEXT,time_updated INTEGER,time_created INTEGER,time_archived INTEGER);
            CREATE TABLE message(id TEXT PRIMARY KEY,session_id TEXT,time_created INTEGER,data TEXT);
            CREATE TABLE part(id TEXT PRIMARY KEY,message_id TEXT,session_id TEXT,time_created INTEGER,data TEXT);";
        for path in [&source, &target] {
            std::fs::create_dir_all(path).unwrap();
            Connection::open(path.join("opencode.db"))
                .unwrap()
                .execute_batch(ddl)
                .unwrap();
        }
        let src = open(&source, true).unwrap();
        src.execute_batch("INSERT INTO project VALUES('p','work','P'); INSERT INTO session VALUES('s','p',NULL,'work','S',1000,1000,NULL); INSERT INTO message VALUES('m','s',1000,'{}');INSERT INTO part VALUES('i','m','s',1000,'{}')").unwrap();
        let file = dir.join("backup.opencodechat");
        let mut req:OperationRequest=serde_json::from_value(json!({"provider":"opencode","language":"en","home":source,"ids":["s"],"action":"backup","output":file})).unwrap();
        crate::native_export::export(&req).unwrap();
        req.home = Some(target.to_string_lossy().into_owned());
        req.package = Some(file.to_string_lossy().into_owned());
        req.action = Operation::PackageInfo;
        assert_eq!(crate::native_export::import(&req).unwrap()["mainCount"], 1);
        req.action = Operation::Inspect;
        assert_eq!(crate::native_export::import(&req).unwrap()["count"], 1);
        let dst = open(&target, false).unwrap();
        assert!(!has(&dst, "session", "id", "s").unwrap());
        req.action = Operation::Import;
        crate::native_export::import(&req).unwrap();
        assert_eq!(
            opencode_dump(&dst, "s").unwrap(),
            opencode_dump(&src, "s").unwrap()
        );
        assert_eq!(crate::native_export::import(&req).unwrap()["count"], 0);
        drop(dst);
        drop(src);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
