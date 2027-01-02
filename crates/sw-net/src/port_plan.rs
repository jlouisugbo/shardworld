use std::collections::BTreeMap;
use std::fmt;
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::Path;

use serde::Deserialize;

use sw_proto::ActorId;

use crate::config::LinkClass;
use crate::error::NetError;

/// An address that is resolved when used: a compose service name may not resolve until its
/// container runs.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct HostPort {
    host: String,
    port: u16,
}

impl HostPort {
    pub fn loopback(port: u16) -> Self {
        Self {
            host: "127.0.0.1".to_string(),
            port,
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn resolve(&self) -> Result<SocketAddr, NetError> {
        (self.host.as_str(), self.port)
            .to_socket_addrs()?
            .next()
            .ok_or(NetError::Io(std::io::ErrorKind::NotFound))
    }
}

impl From<SocketAddr> for HostPort {
    fn from(addr: SocketAddr) -> Self {
        Self {
            host: addr.ip().to_string(),
            port: addr.port(),
        }
    }
}

impl fmt::Display for HostPort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.host, self.port)
    }
}

/// Role defaults, plus `shard_<id>` and `gateway_<id>` overrides.
#[derive(Clone, Debug, Deserialize)]
struct Hosts {
    coordinator: String,
    shard: String,
    gateway: String,
    #[serde(flatten)]
    by_id: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct GatewayPorts {
    client_base: u16,
    metrics_base: u16,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ShardPorts {
    gateway_link_base: u16,
    neighbor_link_base: u16,
    metrics_base: u16,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CoordinatorPorts {
    control: u16,
    metrics: u16,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ToxiproxyPorts {
    api: u16,
    proxy_base: u16,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PostgresPorts {
    port: u16,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PortToml {
    hosts: Hosts,
    gateway: GatewayPorts,
    shard: ShardPorts,
    coordinator: CoordinatorPorts,
    toxiproxy: ToxiproxyPorts,
    postgres: PostgresPorts,
}

#[derive(Clone, Debug)]
pub struct PortPlan {
    inner: PortToml,
}

impl PortPlan {
    pub fn load(path: &Path) -> Result<Self, NetError> {
        let src = std::fs::read_to_string(path)
            .map_err(|e| NetError::Config(format!("read {}: {e}", path.display())))?;
        Self::parse(&src).map_err(|e| NetError::Config(format!("parse {}: {e}", path.display())))
    }

    fn parse(src: &str) -> Result<Self, String> {
        let inner: PortToml = toml::from_str(src).map_err(|e| e.to_string())?;
        for key in inner.hosts.by_id.keys() {
            let id = key
                .strip_prefix("shard_")
                .or_else(|| key.strip_prefix("gateway_"));
            if id.is_none_or(|id| id.parse::<u8>().is_err()) {
                return Err(format!("unknown host key {key}"));
            }
        }
        Ok(Self { inner })
    }

    pub fn host_of(&self, actor: ActorId) -> &str {
        let hosts = &self.inner.hosts;
        let by_id = |key: String, default| hosts.by_id.get(&key).unwrap_or(default).as_str();
        match actor {
            ActorId::Shard(id) => by_id(format!("shard_{}", id.0), &hosts.shard),
            ActorId::Gateway(id) => by_id(format!("gateway_{id}"), &hosts.gateway),
            ActorId::Coordinator => &hosts.coordinator,
            ActorId::Bot(_) => &hosts.gateway,
        }
    }

    fn at(&self, actor: ActorId, base: u16, offset: u8) -> Result<HostPort, NetError> {
        let port = base.checked_add(offset.into()).ok_or_else(|| {
            NetError::Config(format!(
                "port {base} + {offset} for {actor} is out of range"
            ))
        })?;
        Ok(HostPort {
            host: self.host_of(actor).to_string(),
            port,
        })
    }

    pub fn metrics_addr(&self, actor: ActorId) -> Result<HostPort, NetError> {
        match actor {
            ActorId::Gateway(id) => self.at(actor, self.inner.gateway.metrics_base, id),
            ActorId::Shard(id) => self.at(actor, self.inner.shard.metrics_base, id.0),
            ActorId::Coordinator => self.at(actor, self.inner.coordinator.metrics, 0),
            ActorId::Bot(_) => Err(NetError::Config("bots serve no metrics".to_string())),
        }
    }

    pub fn client_addr(&self, gateway: u8) -> Result<HostPort, NetError> {
        let actor = ActorId::Gateway(gateway);
        self.at(actor, self.inner.gateway.client_base, gateway)
    }

    /// Where `actor`, the higher id of a link, listens for links of this class.
    pub fn listen_addr(&self, actor: ActorId, class: LinkClass) -> Result<HostPort, NetError> {
        match (actor, class) {
            (ActorId::Shard(id), LinkClass::GatewayShard) => {
                self.at(actor, self.inner.shard.gateway_link_base, id.0)
            }
            (ActorId::Shard(id), LinkClass::ShardShard) => {
                self.at(actor, self.inner.shard.neighbor_link_base, id.0)
            }
            (ActorId::Coordinator, LinkClass::Coordinator) => {
                self.at(actor, self.inner.coordinator.control, 0)
            }
            (actor, class) => Err(NetError::Config(format!(
                "{actor} does not listen for {class:?} links"
            ))),
        }
    }

    /// The launcher runs Toxiproxy next to itself.
    pub fn toxiproxy_api(&self) -> HostPort {
        HostPort::loopback(self.inner.toxiproxy.api)
    }

    pub fn toxiproxy_proxy_base(&self) -> u16 {
        self.inner.toxiproxy.proxy_base
    }

    pub fn postgres_port(&self) -> u16 {
        self.inner.postgres.port
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sw_core::ShardId;

    const LOCAL: &str = include_str!("../../../config/ports.toml");
    const COMPOSE: &str = include_str!("../../../config/ports.compose.toml");
    const NETEM: &str = include_str!("../../../config/ports.netem.toml");

    fn shard(id: u8) -> ActorId {
        ActorId::Shard(ShardId(id))
    }

    #[test]
    fn port_plan_matches_the_design_table() {
        let plan = PortPlan::parse(LOCAL).unwrap();
        let show = |addr: Result<HostPort, NetError>| addr.unwrap().to_string();
        let coord = ActorId::Coordinator;
        assert_eq!(show(plan.client_addr(1)), "127.0.0.1:25566");
        assert_eq!(
            show(plan.metrics_addr(ActorId::Gateway(2))),
            "127.0.0.1:9002"
        );
        assert_eq!(show(plan.metrics_addr(shard(8))), "127.0.0.1:9108");
        assert_eq!(show(plan.metrics_addr(coord)), "127.0.0.1:9300");
        let listen = |actor, class| show(plan.listen_addr(actor, class));
        assert_eq!(listen(shard(3), LinkClass::GatewayShard), "127.0.0.1:7103");
        assert_eq!(listen(shard(3), LinkClass::ShardShard), "127.0.0.1:7203");
        assert_eq!(listen(coord, LinkClass::Coordinator), "127.0.0.1:7300");
        assert_eq!(plan.toxiproxy_api().port(), 8474);
        assert_eq!(plan.toxiproxy_proxy_base(), 8000);
        assert!(
            plan.listen_addr(ActorId::Gateway(0), LinkClass::GatewayShard)
                .is_err()
        );
    }

    #[test]
    fn compose_and_netem_plans_give_every_actor_its_own_host() {
        let compose = PortPlan::parse(COMPOSE).unwrap();
        let netem = PortPlan::parse(NETEM).unwrap();
        for id in 0..9 {
            assert_eq!(compose.host_of(shard(id)), format!("shard{id}"));
            assert_eq!(netem.host_of(shard(id)), format!("10.77.0.{}", 10 + id));
        }
        assert_eq!(compose.host_of(ActorId::Gateway(0)), "gateway0");
        assert_eq!(compose.host_of(ActorId::Coordinator), "coord");
        assert_eq!(netem.host_of(ActorId::Gateway(0)), "10.77.0.100");
        assert_eq!(netem.host_of(ActorId::Coordinator), "10.77.0.2");
    }

    #[test]
    fn bad_plans_are_errors() {
        let typo = LOCAL.replace("[hosts]", "[hosts]\nshrad_1 = \"x\"");
        assert!(PortPlan::parse(&typo).is_err());
        let high = LOCAL.replace("neighbor_link_base = 7200", "neighbor_link_base = 65530");
        let plan = PortPlan::parse(&high).unwrap();
        assert!(plan.listen_addr(shard(5), LinkClass::ShardShard).is_ok());
        assert!(plan.listen_addr(shard(6), LinkClass::ShardShard).is_err());
    }
}
