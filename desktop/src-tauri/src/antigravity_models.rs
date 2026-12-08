use serde_json::Value;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

pub fn database_for(transcript: &Path) -> Option<PathBuf> {
    let session = transcript.ancestors().nth(3)?;
    let brain = session.parent()?;
    if brain.file_name()? != "brain" {
        return None;
    }
    let mut name = session.file_name()?.to_owned();
    name.push(".db");
    Some(brain.parent()?.join("conversations").join(name))
}

// Antigravity's gen_metadata & steps tables associate serving models, timestamps,
// and token usage with exact step indices via protobuf blobs. Malformed rows are skipped.
fn varint(bytes: &mut &[u8]) -> Option<u64> {
    let mut n = 0;
    for shift in (0..64).step_by(7) {
        let (&b, rest) = bytes.split_first()?;
        *bytes = rest;
        if shift == 63 && b > 1 {
            return None;
        }
        n |= u64::from(b & 127) << shift;
        if b < 128 {
            return Some(n);
        }
    }
    None
}

enum Field<'a> {
    Number(u64),
    Bytes(&'a [u8]),
    Other,
}

fn field<'a>(bytes: &mut &'a [u8]) -> Option<(u64, Field<'a>)> {
    let tag = varint(bytes)?;
    let id = tag >> 3;
    if id == 0 {
        return None;
    }
    let wire = tag & 7;
    if wire == 0 {
        return Some((id, Field::Number(varint(bytes)?)));
    }
    let size = match wire {
        1 => 8,
        2 => usize::try_from(varint(bytes)?).ok()?,
        5 => 4,
        _ => return None,
    };
    let (value, rest) = bytes.split_at_checked(size)?;
    *bytes = rest;
    Some((
        id,
        if wire == 2 {
            Field::Bytes(value)
        } else {
            Field::Other
        },
    ))
}

fn timestamp_ms(mut data: &[u8]) -> Option<i64> {
    let (mut seconds, mut nanos) = (0i64, 0i64);
    while !data.is_empty() {
        match field(&mut data)? {
            (1, Field::Number(s)) => seconds = s as i64,
            (2, Field::Number(n)) => nanos = n as i64,
            _ => {}
        }
    }
    if seconds <= 0 {
        return None;
    }
    let ms_part = if (0..=999_999_999).contains(&nanos) {
        nanos / 1_000_000
    } else {
        0
    };
    seconds.checked_mul(1000)?.checked_add(ms_part)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StepMetadataInfo {
    pub created_at_ms: Option<i64>,
    pub finished_generating_at_ms: Option<i64>,
    pub last_completed_chunk_at_ms: Option<i64>,
    pub completed_at_ms: Option<i64>,
    pub latest_ts_ms: Option<i64>,
    pub output_tokens: u64,
    pub response_id: Option<String>,
    pub message_id: Option<String>,
}

impl StepMetadataInfo {
    pub fn end_ms(&self) -> Option<i64> {
        self.finished_generating_at_ms
            .or(self.last_completed_chunk_at_ms)
            .or(self.completed_at_ms)
    }

    pub fn measured_duration_ms(&self, status: i64) -> Option<u64> {
        // Open statuses (1, 2, 8, 9, 11) and canceled/error/interrupted (6, 7, 12) do not measure speed.
        if matches!(status, 1 | 2 | 6 | 7 | 8 | 9 | 11 | 12) {
            return None;
        }
        let start = self.created_at_ms?;
        let end = self.end_ms()?;
        let diff = end.checked_sub(start)?;
        if !(0..=900_000).contains(&diff) {
            return None;
        }
        Some(diff.max(500) as u64)
    }
}

fn record_ts(ts: Option<i64>, slot: &mut Option<i64>, latest: &mut Option<i64>) {
    if let Some(t) = ts {
        *slot = Some(t);
        *latest = Some(latest.map_or(t, |cur| cur.max(t)));
    }
}

pub fn decode_step_metadata(mut data: &[u8]) -> Option<StepMetadataInfo> {
    let mut info = StepMetadataInfo::default();
    while !data.is_empty() {
        match field(&mut data)? {
            (1, Field::Bytes(b)) => record_ts(timestamp_ms(b), &mut info.created_at_ms, &mut info.latest_ts_ms),
            (6, Field::Bytes(b)) => {
                if let Some(t) = timestamp_ms(b) {
                    info.latest_ts_ms = Some(info.latest_ts_ms.map_or(t, |cur| cur.max(t)));
                }
            }
            (7, Field::Bytes(b)) => record_ts(timestamp_ms(b), &mut info.finished_generating_at_ms, &mut info.latest_ts_ms),
            (8, Field::Bytes(b)) => record_ts(timestamp_ms(b), &mut info.completed_at_ms, &mut info.latest_ts_ms),
            (22, Field::Bytes(b)) => record_ts(timestamp_ms(b), &mut info.last_completed_chunk_at_ms, &mut info.latest_ts_ms),
            (32, Field::Bytes(b)) => {
                if let Some(t) = timestamp_ms(b) {
                    info.latest_ts_ms = Some(info.latest_ts_ms.map_or(t, |cur| cur.max(t)));
                }
            }
            (9, Field::Bytes(mut usage)) => {
                let (mut out, mut think, mut resp) = (0u64, 0u64, 0u64);
                while !usage.is_empty() {
                    match field(&mut usage)? {
                        (3, Field::Number(n)) => out = n,
                        (9, Field::Number(n)) => think = n,
                        (10, Field::Number(n)) => resp = n,
                        (7, Field::Bytes(b)) if b.len() <= 256 => {
                            if let Ok(s) = std::str::from_utf8(b) {
                                let s = s.trim();
                                if !s.is_empty() {
                                    info.message_id = Some(s.to_owned());
                                }
                            }
                        }
                        (11, Field::Bytes(b)) if b.len() <= 256 => {
                            if let Ok(s) = std::str::from_utf8(b) {
                                let s = s.trim();
                                if !s.is_empty() {
                                    info.response_id = Some(s.to_owned());
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if out > 10_000_000 || think > 10_000_000 || resp > 10_000_000 {
                    return None;
                }
                info.output_tokens = if out > 0 { out } else { think.saturating_add(resp) };
            }
            _ => {}
        }
    }
    Some(info)
}

fn decode_executor_metadata(mut data: &[u8]) -> Option<(u64, i64)> {
    let (mut termination_reason, mut last_step_idx) = (0u64, -1i64);
    while !data.is_empty() {
        match field(&mut data)? {
            (1, Field::Number(r)) => termination_reason = r,
            (3, Field::Number(idx)) => last_step_idx = idx as i64,
            _ => {}
        }
    }
    Some((termination_reason, last_step_idx))
}

fn generation(mut data: &[u8]) -> Option<(String, Vec<u64>)> {
    let (mut model, mut label) = (None, None);
    let mut steps = Vec::new();
    while !data.is_empty() {
        match field(&mut data)? {
            (1, Field::Bytes(mut chat)) => {
                while !chat.is_empty() {
                    match field(&mut chat)? {
                        (id @ (19 | 21), Field::Bytes(text)) if text.len() <= 512 => {
                            let name = std::str::from_utf8(text)
                                .ok()
                                .map(str::trim)
                                .filter(|s| !s.is_empty());
                            if id == 19 {
                                model = name;
                            } else {
                                label = name;
                            }
                        }
                        _ => {}
                    }
                }
            }
            (2, Field::Number(n)) => steps.push(n),
            (2, Field::Bytes(mut packed)) => {
                while !packed.is_empty() {
                    steps.push(varint(&mut packed)?);
                }
            }
            _ => {}
        }
    }
    Some((model.or(label)?.to_owned(), steps))
}

#[derive(Default)]
struct LoadedDbMeta {
    models: HashMap<u64, String>,
    durations_ms: HashMap<u64, u64>,
}

fn load_models_and_durations(path: &Path) -> Result<LoadedDbMeta, String> {
    let mut out = LoadedDbMeta::default();
    let Some(db) = database_for(path).filter(|f| f.is_file()) else {
        return Ok(out);
    };
    let snapshot = crate::harnesses::open_sqlite_readonly_snapshot(&db)?;
    let has_table = |name: &str| -> Result<bool, String> {
        snapshot
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                [name],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())
    };
    if has_table("gen_metadata")? {
        let mut stmt = snapshot
            .conn
            .prepare("SELECT data FROM gen_metadata WHERE length(data) <= 16777216 ORDER BY idx, rowid")
            .map_err(|e| e.to_string())?;
        let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            if let Ok(rusqlite::types::ValueRef::Blob(data)) = row.get_ref(0) {
                if let Some((name, steps)) = generation(data) {
                    for step in steps {
                        out.models.insert(step, name.clone());
                    }
                }
            }
        }
    }
    if has_table("steps")? {
        let mut stmt = snapshot
            .conn
            .prepare(
                "SELECT idx, status, metadata FROM steps WHERE step_type = 15 AND metadata IS NOT NULL AND length(metadata) <= 1048576 ORDER BY idx, rowid",
            )
            .map_err(|e| e.to_string())?;
        let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let idx = row.get::<_, i64>(0).unwrap_or(-1);
            let status = row.get::<_, i64>(1).unwrap_or(0);
            if idx < 0 {
                continue;
            }
            if let Ok(rusqlite::types::ValueRef::Blob(blob)) = row.get_ref(2) {
                if let Some(meta) = decode_step_metadata(blob) {
                    if let Some(dur) = meta.measured_duration_ms(status) {
                        out.durations_ms.insert(idx as u64, dur);
                    } else {
                        out.durations_ms.remove(&(idx as u64));
                    }
                }
            }
        }
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AntigravityPhase {
    Generating(Option<i64>),
    Tools,
    Idle,
}

#[derive(Clone, Debug)]
pub struct AntigravityLiveResponse {
    pub key: String,
    pub model: Option<String>,
    pub start_ms: i64,
    pub end_ms: i64,
    pub output_tokens: u64,
}

#[derive(Clone, Debug)]
pub struct AntigravityLiveDb {
    pub session_id: String,
    pub latest_model: Option<String>,
    pub phase: AntigravityPhase,
    pub last_line_ms: i64,
    pub recent_responses: Vec<AntigravityLiveResponse>,
}

/// Read live phase & recent measured responses directly from an Antigravity conversation SQLite DB
/// (and its WAL if present), following Agent Speed METRICS.md 4.8.
pub fn read_live_db_state(db_path: &Path, min_end_ms: i64) -> Result<AntigravityLiveDb, String> {
    let session_id = db_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_owned();
    let snapshot = crate::harnesses::open_sqlite_readonly_snapshot(db_path)?;
    let has_table = |name: &str| -> Result<bool, String> {
        snapshot
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
                [name],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())
    };
    if !has_table("steps")? {
        return Err("Not an Antigravity conversation DB".into());
    }
    let mut step_models: HashMap<u64, String> = HashMap::new();
    if has_table("gen_metadata")? {
        let mut stmt = snapshot
            .conn
            .prepare("SELECT data FROM gen_metadata WHERE length(data) <= 16777216 ORDER BY idx DESC, rowid DESC LIMIT 32")
            .map_err(|e| e.to_string())?;
        let mut blobs = Vec::new();
        let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            if let Ok(rusqlite::types::ValueRef::Blob(data)) = row.get_ref(0) {
                blobs.push(data.to_vec());
            }
        }
        // Apply oldest-to-newest so latest rowid wins for the same step index.
        for data in blobs.into_iter().rev() {
            if let Some((name, steps)) = generation(&data) {
                for step in steps {
                    step_models.insert(step, name.clone());
                }
            }
        }
    }
    let mut terminated_up_to: Option<i64> = None;
    if has_table("executor_metadata")? {
        let mut stmt = snapshot
            .conn
            .prepare("SELECT data FROM executor_metadata WHERE length(data) <= 1048576 ORDER BY idx DESC, rowid DESC LIMIT 8")
            .map_err(|e| e.to_string())?;
        let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            if let Ok(rusqlite::types::ValueRef::Blob(data)) = row.get_ref(0) {
                if let Some((term, last_idx)) = decode_executor_metadata(data) {
                    if term != 0 {
                        terminated_up_to = Some(terminated_up_to.map_or(last_idx, |cur| cur.max(last_idx)));
                    }
                }
            }
        }
    }

    // Read only the newest 64 step rows (<1.5ms even on 40MB+ DBs); reverse so later rowid wins per idx.
    let mut latest_row: Option<(i64, i64, i64, StepMetadataInfo)> = None;
    let mut planner_rows: HashMap<u64, (i64, StepMetadataInfo)> = HashMap::new();
    let mut last_line_ms = 0i64;
    let mut raw_steps: Vec<(i64, i64, i64, Vec<u8>)> = Vec::new();
    let mut stmt = snapshot
        .conn
        .prepare("SELECT idx, step_type, status, CASE WHEN length(metadata) <= 1048576 THEN metadata END FROM steps ORDER BY idx DESC, rowid DESC LIMIT 64")
        .map_err(|e| e.to_string())?;
    let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let idx = row.get::<_, i64>(0).unwrap_or(-1);
        let step_type = row.get::<_, i64>(1).unwrap_or(0);
        let status = row.get::<_, i64>(2).unwrap_or(0);
        if idx < 0 {
            continue;
        }
        if let Ok(rusqlite::types::ValueRef::Blob(blob)) = row.get_ref(3) {
            raw_steps.push((idx, step_type, status, blob.to_vec()));
        }
    }
    for (idx, step_type, status, blob) in raw_steps.into_iter().rev() {
        let Some(meta) = decode_step_metadata(&blob) else {
            continue;
        };
        if let Some(ts) = meta.latest_ts_ms {
            last_line_ms = last_line_ms.max(ts);
        }
        if step_type == 15 {
            planner_rows.insert(idx as u64, (status, meta.clone()));
        }
        if latest_row.as_ref().is_none_or(|(prev_idx, _, _, _)| idx >= *prev_idx) {
            latest_row = Some((idx, step_type, status, meta));
        }
    }

    let mut planner_sorted: Vec<(u64, i64, StepMetadataInfo)> = planner_rows
        .into_iter()
        .map(|(idx, (st, m))| (idx, st, m))
        .collect();
    planner_sorted.sort_by_key(|(idx, _, _)| *idx);

    let mut latest_model = None;
    let mut recent_responses = Vec::new();
    for (idx, status, meta) in planner_sorted {
        let model = step_models.get(&idx).cloned();
        if model.is_some() {
            latest_model = model.clone();
        }
        if meta.output_tokens == 0 {
            continue;
        }
        let Some(dur_ms) = meta.measured_duration_ms(status) else {
            continue;
        };
        let Some(end_ms) = meta.end_ms() else {
            continue;
        };
        if end_ms < min_end_ms {
            continue;
        }
        let start_ms = end_ms - dur_ms as i64;
        let key = meta
            .response_id
            .or(meta.message_id)
            .unwrap_or_else(|| format!("agy:{session_id}:{idx}"));
        recent_responses.push(AntigravityLiveResponse {
            key,
            model,
            start_ms,
            end_ms,
            output_tokens: meta.output_tokens,
        });
    }

    let is_open = |st: i64| matches!(st, 1 | 2 | 8 | 9 | 11);
    let phase = match latest_row {
        None => AntigravityPhase::Idle,
        Some((idx, _, _, _)) if terminated_up_to.is_some_and(|last_idx| last_idx >= idx) => {
            AntigravityPhase::Idle
        }
        Some((_, 15, st, meta)) if is_open(st) => AntigravityPhase::Generating(meta.created_at_ms),
        Some((_, 15, _, _)) => AntigravityPhase::Idle,
        Some((_, 14, 6 | 7 | 12, _)) => AntigravityPhase::Idle,
        Some((_, 14, _, meta)) => AntigravityPhase::Generating(meta.created_at_ms),
        Some((_, _, st, _)) if is_open(st) => AntigravityPhase::Tools,
        Some((_, _, 3, meta)) => AntigravityPhase::Generating(meta.completed_at_ms.or(meta.created_at_ms)),
        Some(_) => AntigravityPhase::Idle,
    };

    Ok(AntigravityLiveDb {
        session_id,
        latest_model,
        phase,
        last_line_ms,
        recent_responses,
    })
}

#[derive(Default)]
pub struct StepModels(Option<Result<LoadedDbMeta, String>>);

impl StepModels {
    fn ensure_loaded(&mut self, path: &Path) -> Option<&LoadedDbMeta> {
        self.0
            .get_or_insert_with(|| load_models_and_durations(path))
            .as_ref()
            .ok()
    }

    pub fn name<'a>(&'a mut self, path: &Path, row: &'a Value) -> Option<&'a str> {
        if let Some(name) = row["model"].as_str().filter(|s| !s.trim().is_empty()) {
            return Some(name);
        }
        let step = row["step_index"].as_u64()?;
        self.ensure_loaded(path)?.models.get(&step).map(String::as_str)
    }

    pub fn duration_ms(&mut self, path: &Path, row: &Value) -> Option<u64> {
        let step = row["step_index"].as_u64()?;
        self.ensure_loaded(path)?.durations_ms.get(&step).copied()
    }

    pub fn complete(&self) -> bool {
        !matches!(self.0, Some(Err(_)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            out.push(b);
            if v == 0 {
                break;
            }
        }
    }

    fn encode_ts_field(field_no: u64, sec: u64, nanos: u64, out: &mut Vec<u8>) {
        let mut inner = Vec::new();
        encode_varint((1 << 3) | 0, &mut inner);
        encode_varint(sec, &mut inner);
        if nanos > 0 {
            encode_varint((2 << 3) | 0, &mut inner);
            encode_varint(nanos, &mut inner);
        }
        encode_varint((field_no << 3) | 2, out);
        encode_varint(inner.len() as u64, out);
        out.extend_from_slice(&inner);
    }

    #[test]
    fn serving_model_and_packed_step_ids_are_decoded_together() {
        // chat_model { model_display_name: "A", response_model: "B" }, steps [7, 300, 9]
        let row = [
            10, 8, 170, 1, 1, b'A', 154, 1, 1, b'B', 18, 3, 7, 172, 2, 16, 9,
        ];
        assert_eq!(generation(&row), Some(("B".into(), vec![7, 300, 9])));
        assert_eq!(generation(&row[..14]), None);
        assert_eq!(generation(&[0xff; 11]), None);
    }

    #[test]
    fn step_metadata_decodes_timestamps_usage_and_enforces_status_and_floor() {
        let mut blob = Vec::new();
        encode_ts_field(1, 1_796_000_000, 100_000_000, &mut blob);
        encode_ts_field(7, 1_796_000_000, 350_000_000, &mut blob); // 250ms -> clamped to 500ms
        let mut usage = Vec::new();
        encode_varint((3 << 3) | 0, &mut usage);
        encode_varint(420, &mut usage);
        encode_varint((9 << 3) | 2, &mut blob);
        encode_varint(usage.len() as u64, &mut blob);
        blob.extend_from_slice(&usage);

        let info = decode_step_metadata(&blob).unwrap();
        assert_eq!(info.output_tokens, 420);
        assert_eq!(info.measured_duration_ms(3), Some(500));
        assert_eq!(info.measured_duration_ms(7), None); // ERROR excluded from speed
        assert_eq!(info.measured_duration_ms(8), None); // GENERATING excluded from speed
    }
}
