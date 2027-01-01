//! A Minecraft Java 26.4.1 server in front of a shardworld cluster.
//!
//! `net` speaks the Minecraft protocol. It reaches the world only through [`world::WorldHandle`].
//! `saves` keeps what players build on disk.

pub mod blocks;
pub mod config;
pub mod net;
pub mod saves;
pub mod world;
