use sw_core::Layout;
use sw_proto::ActorId;

use crate::config::LinkClass;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Topology {
    pub links: Vec<(ActorId, ActorId, LinkClass)>,
}

/// shard–neighbor (per `Layout::neighbors`), every shard–coordinator,
/// every shard–every gateway, every gateway–coordinator.
pub fn topology(layout: &Layout, gateways: u8) -> Topology {
    let mut links = Vec::new();

    for shard in layout.shards() {
        let shard_actor = ActorId::Shard(shard);
        for &neighbor in layout.neighbors(shard) {
            push_link(
                &mut links,
                shard_actor,
                ActorId::Shard(neighbor),
                LinkClass::ShardShard,
            );
        }
        push_link(
            &mut links,
            shard_actor,
            ActorId::Coordinator,
            LinkClass::Coordinator,
        );
        for g in 0..gateways {
            push_link(
                &mut links,
                shard_actor,
                ActorId::Gateway(g),
                LinkClass::GatewayShard,
            );
        }
    }

    for g in 0..gateways {
        push_link(
            &mut links,
            ActorId::Gateway(g),
            ActorId::Coordinator,
            LinkClass::Coordinator,
        );
    }

    links.sort();
    Topology { links }
}

fn push_link(
    links: &mut Vec<(ActorId, ActorId, LinkClass)>,
    a: ActorId,
    b: ActorId,
    class: LinkClass,
) {
    let (low, high) = if a < b { (a, b) } else { (b, a) };
    if !links.contains(&(low, high, class)) {
        links.push((low, high, class));
    }
}

pub fn shard_neighbor_link_count(layout: &Layout) -> usize {
    let mut total = 0;
    for shard in layout.shards() {
        total += layout.neighbors(shard).len();
    }
    total / 2
}

pub fn shard_coordinator_link_count(layout: &Layout) -> usize {
    layout.shard_count() as usize
}

pub fn shard_gateway_link_count(layout: &Layout, gateways: u8) -> usize {
    layout.shard_count() as usize * gateways as usize
}

pub fn gateway_coordinator_link_count(gateways: u8) -> usize {
    gateways as usize
}
