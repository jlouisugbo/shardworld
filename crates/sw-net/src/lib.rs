//! Network transport: emulated and direct links, endpoints.

mod config;
mod direct;
mod emulator;
mod endpoint;
mod error;
mod link;

pub use config::{LinkClass, LinkProfile, NetConfig};
pub use direct::{DirectLink, direct_link_pair};
pub use emulator::{EmulatedLink, Emulator};
pub use endpoint::Endpoint;
pub use error::NetError;
pub use link::{Frame, Inbound, Link, LinkStats};

#[cfg(test)]
mod tests;
