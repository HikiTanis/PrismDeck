//! User-supplied USD per million tokens, applied only to otherwise unpriced requests.
use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferencePrice {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

impl ReferencePrice {
    pub fn cost(&self, input: u64, output: u64, read: u64, write: u64) -> f64 {
        let fresh = input.saturating_sub(read).saturating_sub(write);
        (fresh as f64 * self.input
            + output as f64 * self.output
            + read as f64 * self.cache_read
            + write as f64 * self.cache_write)
            / 1_000_000.0
    }
}

pub type Prices = HashMap<String, ReferencePrice>;

pub fn load(path: &Path) -> Result<Prices, String> {
    if !path.try_exists().map_err(|e| e.to_string())? {
        return Ok(Prices::new());
    }
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare("SELECT model, input, output, cache_read, cache_write FROM reference_prices")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                ReferencePrice {
                    input: r.get(1)?,
                    output: r.get(2)?,
                    cache_read: r.get(3)?,
                    cache_write: r.get(4)?,
                },
            ))
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Prices, _>>()
        .map_err(|e| e.to_string())
}

pub fn local_path() -> std::path::PathBuf {
    crate::search_index::app_data_root().join("model-prices.sqlite")
}

pub fn save(path: &Path, model: &str, price: Option<ReferencePrice>) -> Result<(), String> {
    let key = model.trim().to_ascii_lowercase();
    if key.is_empty() || key.len() > 512 || key.chars().any(char::is_control) {
        return Err("Invalid model ID".into());
    }
    if let Some(p) = price {
        if ![p.input, p.output, p.cache_read, p.cache_write]
            .iter()
            .all(|v| v.is_finite() && (0.0..=1e9).contains(v))
        {
            return Err("Invalid USD price per million tokens".into());
        }
    }
    std::fs::create_dir_all(path.parent().ok_or("Invalid pricing path")?)
        .map_err(|e| e.to_string())?;
    let mut conn = Connection::open(path).map_err(|e| e.to_string())?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS reference_prices (model TEXT PRIMARY KEY, input REAL NOT NULL, output REAL NOT NULL, cache_read REAL NOT NULL, cache_write REAL NOT NULL)").map_err(|e| e.to_string())?;
    match price {
        Some(p) => tx.execute(
            "INSERT OR REPLACE INTO reference_prices VALUES (?1, ?2, ?3, ?4, ?5)",
            params![key, p.input, p.output, p.cache_read, p.cache_write],
        ),
        None => tx.execute("DELETE FROM reference_prices WHERE model=?1", [key]),
    }
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}
