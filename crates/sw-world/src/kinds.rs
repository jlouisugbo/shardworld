use std::collections::BTreeMap;

use serde::Deserialize;
use sw_core::{ConfigError, ValidatedConfig};

use crate::entity::EntityKind;

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KindInfo {
    pub width: f64,
    pub height: f64,
    pub max_health: f64,
}

pub struct EntityKindTable {
    kinds: BTreeMap<String, KindInfo>,
}

impl EntityKindTable {
    pub fn from_config(cfg: &ValidatedConfig) -> Result<Self, ConfigError> {
        let raw: BTreeMap<String, KindInfo> = cfg
            .ext_section("entity_kinds")?
            .ok_or_else(|| ConfigError::Schema("missing [entity_kinds] section".into()))?;
        let table = Self { kinds: raw };
        for kind in EntityKind::ALL {
            let key = kind.config_key();
            if !table.kinds.contains_key(key) {
                return Err(ConfigError::Schema(format!(
                    "missing entity_kinds.{key} in config"
                )));
            }
        }
        Ok(table)
    }

    pub fn info(&self, kind: EntityKind) -> &KindInfo {
        &self.kinds[kind.config_key()]
    }

    pub fn max_half_width(&self) -> f64 {
        self.kinds
            .values()
            .map(|k| k.width / 2.0)
            .fold(0.0_f64, f64::max)
    }
}
