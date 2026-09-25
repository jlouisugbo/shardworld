//! Network transport: emulated and direct links, endpoints, harness.

mod config;
mod direct;
mod emulator;
mod endpoint;
mod error;
mod harness;
mod link;
mod topology;

pub use config::{LinkClass, LinkProfile, NetConfig};
pub use direct::{DirectLink, direct_link_pair};
pub use emulator::{EmulatedLink, Emulator};
pub use endpoint::Endpoint;
pub use error::NetError;
pub use harness::{Actor, Harness};
pub use link::{Frame, Inbound, Link, LinkStats};
pub use topology::{
    Topology, gateway_coordinator_link_count, shard_coordinator_link_count,
    shard_gateway_link_count, shard_neighbor_link_count, topology,
};

#[cfg(test)]
mod tests;
