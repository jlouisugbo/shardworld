use std::collections::BTreeMap;
use std::thread::{self, JoinHandle};

use crossbeam_channel::{Receiver, Sender};
use sw_proto::ActorId;

use crate::config::{LinkProfile, NetConfig};
use crate::direct::direct_link_pair;
use crate::emulator::Emulator;
use crate::endpoint::Endpoint;
use crate::error::NetError;
use crate::link::{Inbound, Link};
use crate::topology::Topology;

pub trait Actor: Send + 'static {
    fn id(&self) -> ActorId;
    fn run(self: Box<Self>, ep: Endpoint);
}

pub struct Harness {
    handles: Vec<(ActorId, JoinHandle<()>)>,
    emulators: Vec<Emulator>,
}

impl Harness {
    /// In-process: builds an Endpoint per actor with EmulatedLinks per topology & profiles.
    pub fn spawn_emulated(
        actors: Vec<Box<dyn Actor>>,
        topo: &Topology,
        net: &NetConfig,
    ) -> Result<Harness, NetError> {
        let (endpoints, emulators) = build_endpoints(actors, topo, net, true)?;
        Ok(Harness {
            handles: spawn_threads(endpoints),
            emulators,
        })
    }

    /// Zero-latency, lossless, synchronous links (for reference mode/determinism).
    pub fn spawn_direct(actors: Vec<Box<dyn Actor>>, topo: &Topology) -> Result<Harness, NetError> {
        let (endpoints, emulators) = build_endpoints(actors, topo, &default_lossless_net(), false)?;
        Ok(Harness {
            handles: spawn_threads(endpoints),
            emulators,
        })
    }

    pub fn join(self) {
        for (id, handle) in self.handles {
            handle
                .join()
                .unwrap_or_else(|_| panic!("actor {id:?} thread panicked"));
        }
        for mut emulator in self.emulators {
            emulator.shutdown();
        }
    }
}

fn default_lossless_net() -> NetConfig {
    let zero = LinkProfile {
        base_ms: 0.0,
        jitter_ms: 0.0,
        bandwidth_mbit: 0.0,
        loss: 0.0,
        reorder_prob: 0.0,
        reorder_window_ms: 0.0,
    };
    let mut profiles = BTreeMap::new();
    profiles.insert("lan".to_string(), zero.clone());
    profiles.insert("gateway_shard".to_string(), zero);
    NetConfig {
        shard_link: "lan".to_string(),
        gateway_shard_link: "gateway_shard".to_string(),
        coordinator_link: "gateway_shard".to_string(),
        client_mix: Vec::new(),
        emulator_seed: 0,
        profiles,
    }
}

fn link_seed(net: &NetConfig, low: ActorId, high: ActorId) -> u64 {
    let lo = low.numeric() as u64;
    let hi = high.numeric() as u64;
    net.emulator_seed ^ lo ^ (hi << 32) ^ (hi >> 32)
}

type ActorEndpoints = Vec<(Box<dyn Actor>, Endpoint)>;

fn peer_inbound(
    peer_tx: &mut BTreeMap<(ActorId, ActorId), Sender<Inbound>>,
    peer_rx: &mut BTreeMap<(ActorId, ActorId), Receiver<Inbound>>,
    dest: ActorId,
    src: ActorId,
) -> Sender<Inbound> {
    let key = (dest, src);
    if let Some(tx) = peer_tx.get(&key) {
        return tx.clone();
    }
    let (tx, rx) = crossbeam_channel::unbounded();
    peer_tx.insert(key, tx.clone());
    peer_rx.insert(key, rx);
    tx
}

fn build_endpoints(
    actors: Vec<Box<dyn Actor>>,
    topo: &Topology,
    net: &NetConfig,
    emulated: bool,
) -> Result<(ActorEndpoints, Vec<Emulator>), NetError> {
    let actor_ids: BTreeMap<ActorId, ()> = actors.iter().map(|a| (a.id(), ())).collect();
    let mut peer_tx: BTreeMap<(ActorId, ActorId), Sender<Inbound>> = BTreeMap::new();
    let mut peer_rx: BTreeMap<(ActorId, ActorId), Receiver<Inbound>> = BTreeMap::new();
    let mut link_map: BTreeMap<(ActorId, ActorId), Box<dyn Link>> = BTreeMap::new();
    let mut emulators = Vec::new();

    for &(low, high, class) in &topo.links {
        let profile = net.profile_for_class(class)?;
        let to_low = peer_inbound(&mut peer_tx, &mut peer_rx, low, high);
        let to_high = peer_inbound(&mut peer_tx, &mut peer_rx, high, low);

        if emulated {
            let mut emulator = Emulator::start(link_seed(net, low, high));
            let (low_link, high_link) = emulator.link_pair(low, high, profile, to_low, to_high);
            link_map.insert((low, high), Box::new(low_link));
            link_map.insert((high, low), Box::new(high_link));
            emulators.push(emulator);
        } else {
            let (low_link, high_link) = direct_link_pair(low, high, to_low, to_high);
            link_map.insert((low, high), Box::new(low_link));
            link_map.insert((high, low), Box::new(high_link));
        }
    }

    let mut out = Vec::new();
    for actor in actors {
        let id = actor.id();
        let mut rx_map: BTreeMap<ActorId, Receiver<Inbound>> = BTreeMap::new();
        for peer in actor_ids.keys() {
            if *peer == id {
                continue;
            }
            if let Some(rx) = peer_rx.remove(&(id, *peer)) {
                rx_map.insert(*peer, rx);
            }
        }
        let mut ep = Endpoint::new(id, rx_map);
        for peer in actor_ids.keys() {
            if *peer == id {
                continue;
            }
            if let Some(link) = link_map.remove(&(id, *peer)) {
                ep.add_link(link);
            }
        }
        out.push((actor, ep));
    }

    Ok((out, emulators))
}

fn spawn_threads(endpoints: Vec<(Box<dyn Actor>, Endpoint)>) -> Vec<(ActorId, JoinHandle<()>)> {
    endpoints
        .into_iter()
        .map(|(actor, ep)| {
            let id = actor.id();
            let handle = thread::spawn(move || actor.run(ep));
            (id, handle)
        })
        .collect()
}
