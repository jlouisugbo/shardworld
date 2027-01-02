use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use sw_core::{ConfigError, ValidatedConfig};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreConfig {
    pub kind: StoreKindName,
    pub data_dir: PathBuf,
    pub postgres_url: String,
    pub unload_after_ticks: u64,
    pub load_margin_chunks: i32,
    pub save_batch: u32,
    pub disk_latency_ms: f64,
    pub disk_iops_cap: u32,
    pub checkpoint_dir: PathBuf,
    pub keep_checkpoints: u32,
}

impl StoreConfig {
    pub fn from_config(cfg: &ValidatedConfig) -> Result<Self, ConfigError> {
        cfg.ext_section("store")?
            .ok_or_else(|| ConfigError::Schema("missing [store] section".into()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoreKindName {
    Rocksdb,
    Redb,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreKind {
    RocksDb,
    Redb,
    Memory,
}

impl From<StoreKindName> for StoreKind {
    fn from(name: StoreKindName) -> Self {
        match name {
            StoreKindName::Rocksdb => Self::RocksDb,
            StoreKindName::Redb => Self::Redb,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sw_core::Config;

    #[test]
    fn default_config_has_a_valid_store_section() {
        let cfg = Config::from_toml_str(include_str!("../../../config/default.toml"))
            .unwrap()
            .validate()
            .unwrap();
        let store = StoreConfig::from_config(&cfg).unwrap();
        assert_eq!(StoreKind::from(store.kind), StoreKind::RocksDb);
        assert_eq!(store.save_batch, 256);
        assert_eq!(store.keep_checkpoints, 2);
    }
}
