use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sw_core::ValidatedConfig;

use crate::error::NetError;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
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
    pub ack_interval_ms: u64,
    pub ack_frame_batch: u64,
    pub reconnect_min_ms: u64,
    pub reconnect_max_ms: u64,
    pub connect_timeout_ms: u64,
    pub send_buffer_max_bytes: usize,
    pub inbound_queue_frames: usize,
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

impl LinkProfile {
    fn validate(&self, name: &str) -> Result<(), NetError> {
        let amounts = [
            self.base_ms,
            self.jitter_ms,
            self.bandwidth_mbit,
            self.reorder_window_ms,
        ];
        let probabilities = [self.loss, self.reorder_prob];
        if amounts.iter().all(|v| v.is_finite() && *v >= 0.0)
            && probabilities.iter().all(|p| (0.0..=1.0).contains(p))
        {
            Ok(())
        } else {
            Err(NetError::Config(format!(
                "net profile {name} has a negative, non-finite or out-of-range value"
            )))
        }
    }
}

impl NetConfig {
    pub fn from_validated(cfg: &ValidatedConfig) -> Result<Self, NetError> {
        let net: Self = cfg
            .ext_section("net")
            .map_err(|e| NetError::Config(e.to_string()))?
            .ok_or_else(|| NetError::Config("[net] section missing".to_string()))?;
        net.validate()?;
        Ok(net)
    }

    fn validate(&self) -> Result<(), NetError> {
        for (name, profile) in &self.profiles {
            profile.validate(name)?;
        }
        let positive = [
            ("ack_interval_ms", self.ack_interval_ms),
            ("ack_frame_batch", self.ack_frame_batch),
            ("reconnect_min_ms", self.reconnect_min_ms),
            ("connect_timeout_ms", self.connect_timeout_ms),
            ("send_buffer_max_bytes", self.send_buffer_max_bytes as u64),
            ("inbound_queue_frames", self.inbound_queue_frames as u64),
        ];
        if let Some((key, _)) = positive.iter().find(|(_, value)| *value == 0) {
            return Err(NetError::Config(format!("net.{key} must be > 0")));
        }
        if self.reconnect_max_ms < self.reconnect_min_ms {
            return Err(NetError::Config(
                "net.reconnect_max_ms must be >= net.reconnect_min_ms".to_string(),
            ));
        }
        Ok(())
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LauncherConfig {
    pub toxiproxy_bin: String,
    pub health_timeout_ms: u64,
    pub restart_delay_ms: u64,
    pub stop_timeout_ms: u64,
    pub poll_ms: u64,
    pub ping_samples: u32,
    pub ping_timeout_ms: u64,
}

impl LauncherConfig {
    pub fn from_validated(cfg: &ValidatedConfig) -> Result<Self, NetError> {
        cfg.ext_section("launcher")
            .map_err(|e| NetError::Config(e.to_string()))?
            .ok_or_else(|| NetError::Config("[launcher] section missing".to_string()))
    }
}
