use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sw_proto::ActorId;

use crate::config::LinkClass;
use crate::error::NetError;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProxyEntry {
    pub low: ActorId,
    pub high: ActorId,
    pub port: u16,
    pub class: LinkClass,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ProxyMap {
    pub entries: Vec<ProxyEntry>,
}

impl ProxyMap {
    pub fn ports_by_link(&self) -> BTreeMap<(ActorId, ActorId), u16> {
        self.entries
            .iter()
            .map(|entry| ((entry.low, entry.high), entry.port))
            .collect()
    }

    pub fn load(run_dir: &Path) -> Result<Option<Self>, NetError> {
        let path = run_dir.join("proxies.json");
        if !path.exists() {
            return Ok(None);
        }
        let src = std::fs::read_to_string(&path)
            .map_err(|e| NetError::Config(format!("read {}: {e}", path.display())))?;
        let map = serde_json::from_str(&src)
            .map_err(|e| NetError::Config(format!("parse {}: {e}", path.display())))?;
        Ok(Some(map))
    }
}
