//! Shared Rust embedded DB (`home/log10.redb`, redb) for settings and the model cache across CLI
//! and GUI. Its old `providers` table is only read once, to move it into `providers.toml`
//! (`config::convert_legacy`), and then dropped.
use redb::{Database, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const FILE: &str = "log10.redb";

const PROVIDERS: TableDefinition<&str, &str> = TableDefinition::new("providers");
const SETTINGS: TableDefinition<&str, &str> = TableDefinition::new("settings");
const MODEL_CACHE: TableDefinition<&str, &str> = TableDefinition::new("model_cache");

fn default_true() -> bool {
    true
}

/// A row of the old `providers` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ProviderRow {
    pub format: String,
    pub base_url: String,
    #[serde(default)]
    pub api_key_env: String,
    #[serde(default)]
    pub key: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogModel {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output: Option<u32>,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub reasoning: bool,
}

fn db_path(home: &Path) -> PathBuf {
    home.join(FILE)
}

fn open_rw(home: &Path) -> Result<Database, String> {
    std::fs::create_dir_all(home).map_err(|e| format!("db dir: {e}"))?;
    let path = db_path(home);
    let mut attempt = 0_u8;
    loop {
        match Database::create(&path) {
            Ok(db) => return Ok(db),
            Err(redb::DatabaseError::DatabaseAlreadyOpen) if attempt < 20 => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(e) => return Err(format!("db open: {e}")),
        }
    }
}

fn open_ro(home: &Path) -> Result<Option<Database>, String> {
    let path = db_path(home);
    if !path.exists() {
        return Ok(None);
    }
    let mut attempt = 0_u8;
    loop {
        match Database::open(&path) {
            Ok(db) => return Ok(Some(db)),
            Err(redb::DatabaseError::DatabaseAlreadyOpen) if attempt < 20 => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(e) => return Err(format!("db open: {e}")),
        }
    }
}

pub(crate) fn legacy_providers(home: &Path) -> Result<BTreeMap<String, ProviderRow>, String> {
    let Some(db) = open_ro(home)? else {
        return Ok(BTreeMap::new());
    };
    let rx = db.begin_read().map_err(|e| format!("db read: {e}"))?;
    let table = match rx.open_table(PROVIDERS) {
        Ok(t) => t,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(BTreeMap::new()),
        Err(e) => return Err(format!("db table: {e}")),
    };
    let mut out = BTreeMap::new();
    let iter = table.iter().map_err(|e| format!("db iter: {e}"))?;
    for entry in iter {
        let (k, v) = entry.map_err(|e| format!("db row: {e}"))?;
        let row: ProviderRow =
            serde_json::from_str(v.value()).map_err(|e| format!("db decode provider: {e}"))?;
        out.insert(k.value().to_owned(), row);
    }
    Ok(out)
}

/// Drops the old `providers` table (its rows are in `providers.toml` now).
pub(crate) fn drop_legacy_providers(home: &Path) -> Result<(), String> {
    let db = open_rw(home)?;
    let wx = db.begin_write().map_err(|e| format!("db write: {e}"))?;
    wx.delete_table(PROVIDERS)
        .map_err(|e| format!("db drop: {e}"))?;
    wx.commit().map_err(|e| format!("db commit: {e}"))
}

/// Writes rows into the old table, as an old version did.
#[cfg(test)]
pub(crate) fn put_legacy_providers(
    home: &Path,
    map: &BTreeMap<String, ProviderRow>,
) -> Result<(), String> {
    let db = open_rw(home)?;
    let wx = db.begin_write().map_err(|e| format!("db write: {e}"))?;
    {
        let mut table = wx
            .open_table(PROVIDERS)
            .map_err(|e| format!("db table: {e}"))?;
        for (name, row) in map {
            let json = serde_json::to_string(row).map_err(|e| format!("db encode: {e}"))?;
            table
                .insert(name.as_str(), json.as_str())
                .map_err(|e| format!("db insert: {e}"))?;
        }
    }
    wx.commit().map_err(|e| format!("db commit: {e}"))
}

pub fn get_setting(home: &Path, key: &str) -> Result<Option<String>, String> {
    let Some(db) = open_ro(home)? else {
        return Ok(None);
    };
    let rx = db.begin_read().map_err(|e| format!("db read: {e}"))?;
    let table = match rx.open_table(SETTINGS) {
        Ok(t) => t,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(None),
        Err(e) => return Err(format!("db table: {e}")),
    };
    let val = table.get(key).map_err(|e| format!("db get: {e}"))?;
    Ok(val.map(|g| g.value().to_owned()))
}

pub fn set_setting(home: &Path, key: &str, json: &str) -> Result<(), String> {
    let db = open_rw(home)?;
    let wx = db.begin_write().map_err(|e| format!("db write: {e}"))?;
    {
        let mut table = wx
            .open_table(SETTINGS)
            .map_err(|e| format!("db table: {e}"))?;
        table
            .insert(key, json)
            .map_err(|e| format!("db insert: {e}"))?;
    }
    wx.commit().map_err(|e| format!("db commit: {e}"))
}

pub fn list_model_cache(home: &Path) -> Result<BTreeMap<String, Vec<CatalogModel>>, String> {
    let Some(db) = open_ro(home)? else {
        return Ok(BTreeMap::new());
    };
    let rx = db.begin_read().map_err(|e| format!("db read: {e}"))?;
    let table = match rx.open_table(MODEL_CACHE) {
        Ok(t) => t,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(BTreeMap::new()),
        Err(e) => return Err(format!("db table: {e}")),
    };
    let mut out = BTreeMap::new();
    let iter = table.iter().map_err(|e| format!("db iter: {e}"))?;
    for entry in iter {
        let (k, v) = entry.map_err(|e| format!("db row: {e}"))?;
        let rows: Vec<CatalogModel> =
            serde_json::from_str(v.value()).map_err(|e| format!("db decode models: {e}"))?;
        out.insert(k.value().to_owned(), rows);
    }
    Ok(out)
}

pub fn set_model_cache(home: &Path, provider: &str, models: &[CatalogModel]) -> Result<(), String> {
    let db = open_rw(home)?;
    let wx = db.begin_write().map_err(|e| format!("db write: {e}"))?;
    {
        let mut table = wx
            .open_table(MODEL_CACHE)
            .map_err(|e| format!("db table: {e}"))?;
        let json = serde_json::to_string(models).map_err(|e| format!("db encode models: {e}"))?;
        table
            .insert(provider, json.as_str())
            .map_err(|e| format!("db insert: {e}"))?;
    }
    wx.commit().map_err(|e| format!("db commit: {e}"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn providers_and_settings_round_trip_and_replace() {
        let dir = std::env::temp_dir().join(format!("log10-db-test-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        assert!(legacy_providers(&dir).unwrap().is_empty());
        assert_eq!(get_setting(&dir, "gui").unwrap(), None);
        assert!(list_model_cache(&dir).unwrap().is_empty());

        let map = BTreeMap::from([(
            "opencode".to_owned(),
            ProviderRow {
                format: "chat".into(),
                base_url: "https://opencode.ai/zen/v1".into(),
                api_key_env: "OPENCODE_API_KEY".into(),
                key: "opencode".into(),
                enabled: true,
            },
        )]);
        put_legacy_providers(&dir, &map).unwrap();
        assert_eq!(legacy_providers(&dir).unwrap(), map);
        drop_legacy_providers(&dir).unwrap();
        assert!(legacy_providers(&dir).unwrap().is_empty());

        set_setting(&dir, "gui", r#"{"lang":"ja"}"#).unwrap();
        assert_eq!(
            get_setting(&dir, "gui").unwrap().as_deref(),
            Some(r#"{"lang":"ja"}"#)
        );

        let models = vec![CatalogModel {
            id: "gpt-4o".into(),
            label: Some("GPT-4o".into()),
            context_window: Some(128_000),
            max_output: Some(16_384),
            vision: true,
            reasoning: false,
        }];
        set_model_cache(&dir, "openai", &models).unwrap();
        assert_eq!(list_model_cache(&dir).unwrap().get("openai"), Some(&models));
        std::fs::remove_dir_all(&dir).ok();
    }
}
