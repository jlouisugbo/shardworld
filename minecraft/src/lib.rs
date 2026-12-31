//! A Minecraft Java 26.4.1 server in front of a shardworld world.
//!
//! `net` speaks the Minecraft protocol. It reaches the world only through [`world::WorldHandle`].

pub mod blocks;
pub mod config;
pub mod flat;
pub mod movement;
pub mod net;
pub mod world;
