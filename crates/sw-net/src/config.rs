use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sw_core::ValidatedConfig;

use crate::error::NetError;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LinkClass {
    ShardShard,
    GatewayShard,
    Coordinator,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetConfig {
    pub shard_link: String,
    pub gateway_shard_link: String,
    pub coordinator_link: String,
    pub client_mix: Vec<(String, f64)>,
    pub emulator_seed: u64,
    pub profiles: BTreeMap<String, LinkProfile>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkProfile {
    pub base_ms: f64,
    pub jitter_ms: f64,
    pub bandwidth_mbit: f64,
    pub loss: f64,
    pub reorder_prob: f64,
    pub reorder_window_ms: f64,
}

impl NetConfig {
    pub fn from_validated(cfg: &ValidatedConfig) -> Result<Self, NetError> {
        cfg.ext_section("net")
            .map_err(|e| NetError::Config(e.to_string()))?
            .ok_or_else(|| NetError::Config("[net] section missing".to_string()))
    }

    pub fn profile(&self, name: &str) -> Result<LinkProfile, NetError> {
        self.profiles
            .get(name)
            .cloned()
            .ok_or_else(|| NetError::Config(format!("unknown net profile {name}")))
    }

    pub fn profile_for_class(&self, class: LinkClass) -> Result<LinkProfile, NetError> {
        let name = match class {
            LinkClass::ShardShard => &self.shard_link,
            LinkClass::GatewayShard => &self.gateway_shard_link,
            LinkClass::Coordinator => &self.coordinator_link,
        };
        self.profile(name)
    }
}
