//! Converts positions and config to the integers that `sw_verified::handoff` decides on.

use sw_verified::handoff::{Decision, Root, Rules, UNITS_PER_BLOCK, decide};
use thiserror::Error;

use crate::config::SeamsConfig;
use crate::ids::{ShardId, Tick};
use crate::layout::Layout;

#[derive(Clone, Copy, Debug, PartialEq, Error)]
pub enum HandoffError {
    #[error("hysteresis_blocks = {0} must be a multiple of 1/{UNITS_PER_BLOCK} block in range")]
    Hysteresis(f64),
    #[error("halo_width_chunks = {0} must not be negative")]
    HaloWidth(i32),
    #[error("position is not a number")]
    PositionNotANumber,
    #[error("{0} is not in this layout")]
    UnknownShard(ShardId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HandoffRules(Rules);

impl HandoffRules {
    pub fn new(seams: &SeamsConfig) -> Result<Self, HandoffError> {
        let units = seams.hysteresis_blocks * UNITS_PER_BLOCK as f64;
        // Rounding a fractional limit would move it, so only exact values are accepted.
        if units.fract() != 0.0 || !(0.0..=f64::from(u32::MAX)).contains(&units) {
            return Err(HandoffError::Hysteresis(seams.hysteresis_blocks));
        }
        Ok(Self(Rules {
            hysteresis: units as u32,
            halo_chunks: u32::try_from(seams.halo_width_chunks)
                .map_err(|_| HandoffError::HaloWidth(seams.halo_width_chunks))?,
            cooldown_ticks: seams.handoff_cooldown_ticks,
        }))
    }
}

/// The root of an entity group, at the end of a tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HandoffRoot {
    /// The shard that owns it now.
    pub shard: ShardId,
    pub x: f64,
    pub z: f64,
    pub last_transfer: Option<Tick>,
    pub forced: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffDecision {
    Stay,
    /// No shard owns the position, so there is nowhere to send the group.
    OutsideWorld,
    /// `forced` is true if the transfer was requested or overrides the cooldown.
    HandOff {
        target: ShardId,
        forced: bool,
    },
}

impl Layout {
    /// Whether to transfer the group of `root` at the end of tick `now`.
    pub fn handoff(
        &self,
        rules: &HandoffRules,
        root: &HandoffRoot,
        now: Tick,
    ) -> Result<HandoffDecision, HandoffError> {
        let root_units = Root {
            shard: u32::from(root.shard.0),
            x: units(root.x)?,
            z: units(root.z)?,
            last_transfer: root.last_transfer.map(|tick| tick.0),
            forced: root.forced,
        };
        match decide(&self.partition, rules.0, root_units, now.0) {
            None => Err(HandoffError::UnknownShard(root.shard)),
            Some(Decision::Stay) => Ok(HandoffDecision::Stay),
            Some(Decision::OutsideWorld) => Ok(HandoffDecision::OutsideWorld),
            Some(Decision::HandOff { target, forced }) => Ok(HandoffDecision::HandOff {
                target: ShardId(target as u8),
                forced,
            }),
        }
    }
}

/// Multiplying by a power of two is exact, and out-of-range values saturate far outside any world.
fn units(blocks: f64) -> Result<i64, HandoffError> {
    if blocks.is_nan() {
        return Err(HandoffError::PositionNotANumber);
    }
    Ok((blocks * UNITS_PER_BLOCK as f64).floor() as i64)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::{CHUNK_SIZE, ChunkPos, ChunkRect, Config, LayoutKind};

    const HERE: ShardId = ShardId(4);
    const WEST: f64 = 512.0;
    const EAST: f64 = 1024.0;

    fn seams() -> SeamsConfig {
        Config::from_toml_str(include_str!("../../../config/default.toml"))
            .unwrap()
            .validate()
            .unwrap()
            .cfg
            .seams
    }

    /// 3x3 shards of 32 chunks; shard 4 in the middle covers 512..1024 on both axes.
    fn grid() -> Layout {
        Layout::new(LayoutKind::Grid, 96, 32, 3, 3, 0).unwrap()
    }

    fn brick() -> Layout {
        Layout::new(LayoutKind::Brick, 96, 32, 3, 3, 16).unwrap()
    }

    fn root(x: f64, z: f64) -> HandoffRoot {
        HandoffRoot {
            shard: HERE,
            x,
            z,
            last_transfer: None,
            forced: false,
        }
    }

    fn decide_at(root: HandoffRoot, now: u64) -> HandoffDecision {
        let rules = HandoffRules::new(&seams()).unwrap();
        grid().handoff(&rules, &root, Tick(now)).unwrap()
    }

    fn to(target: u8, forced: bool) -> HandoffDecision {
        HandoffDecision::HandOff {
            target: ShardId(target),
            forced,
        }
    }

    #[test]
    fn hysteresis_limits_are_exact() {
        let below = |v: f64| f64::from_bits(v.to_bits() - 1);
        assert_eq!(
            decide_at(root(below(EAST + 8.0), 700.0), 0),
            HandoffDecision::Stay
        );
        assert_eq!(decide_at(root(EAST + 8.0, 700.0), 0), to(5, false));
        assert_eq!(decide_at(root(WEST - 8.0, 700.0), 0), HandoffDecision::Stay);
        assert_eq!(decide_at(root(below(WEST - 8.0), 700.0), 0), to(3, false));
    }

    #[test]
    fn corner_crossing_goes_to_the_diagonal_shard() {
        assert_eq!(decide_at(root(EAST + 9.0, EAST + 1.0), 0), to(8, false));
        assert_eq!(
            decide_at(root(EAST + 7.0, EAST + 7.0), 0),
            HandoffDecision::Stay
        );
    }

    #[test]
    fn cooldown_holds_until_it_expires_or_the_root_passes_the_halo() {
        let recent = |x| HandoffRoot {
            last_transfer: Some(Tick(50)),
            ..root(x, 700.0)
        };
        assert_eq!(decide_at(recent(EAST + 31.9), 149), HandoffDecision::Stay);
        assert_eq!(decide_at(recent(EAST + 31.9), 150), to(5, false));
        assert_eq!(decide_at(recent(EAST + 32.0), 149), to(5, true));
    }

    #[test]
    fn forced_transfer_skips_hysteresis_and_cooldown_but_not_ownership() {
        let forced = |x| HandoffRoot {
            forced: true,
            last_transfer: Some(Tick(50)),
            ..root(x, 700.0)
        };
        assert_eq!(decide_at(forced(EAST), 51), to(5, true));
        assert_eq!(decide_at(forced(EAST - 0.5), 51), HandoffDecision::Stay);
        assert_eq!(decide_at(forced(-1.0), 51), HandoffDecision::OutsideWorld);
        assert_eq!(
            decide_at(forced(f64::INFINITY), 51),
            HandoffDecision::OutsideWorld
        );
    }

    #[test]
    fn bad_input_is_an_error() {
        let rules = HandoffRules::new(&seams()).unwrap();
        assert_eq!(
            grid().handoff(&rules, &root(f64::NAN, 0.0), Tick(0)),
            Err(HandoffError::PositionNotANumber)
        );
        let stranger = HandoffRoot {
            shard: ShardId(9),
            ..root(0.0, 0.0)
        };
        assert_eq!(
            grid().handoff(&rules, &stranger, Tick(0)),
            Err(HandoffError::UnknownShard(ShardId(9)))
        );
        for hysteresis_blocks in [8.1, -1.0, f64::NAN, f64::INFINITY] {
            let seams = SeamsConfig {
                hysteresis_blocks,
                ..seams()
            };
            assert!(HandoffRules::new(&seams).is_err());
        }
    }

    /// The same rules written out step by step, on the original floating-point position.
    fn by_the_spec(layout: &Layout, root: &HandoffRoot, now: Tick) -> HandoffDecision {
        let seams = seams();
        let rect = layout.rect(root.shard);
        let chunk = ChunkPos::containing(root.x, root.z);
        if rect.contains(chunk) {
            return HandoffDecision::Stay;
        }
        let Some(target) = layout.shard_of(chunk) else {
            return HandoffDecision::OutsideWorld;
        };
        if root.forced {
            return HandoffDecision::HandOff {
                target,
                forced: true,
            };
        }
        let h = seams.hysteresis_blocks;
        let edge = |chunks: i32| f64::from(chunks * CHUNK_SIZE);
        let past_x = root.x < edge(rect.x0) - h || root.x >= edge(rect.x1) + h;
        let past_z = root.z < edge(rect.z0) - h || root.z >= edge(rect.z1) + h;
        if !past_x && !past_z {
            return HandoffDecision::Stay;
        }
        let cooling = root
            .last_transfer
            .is_some_and(|t| now.since(t) < seams.handoff_cooldown_ticks);
        let w = seams.halo_width_chunks;
        let halo = ChunkRect::new(rect.x0 - w, rect.z0 - w, rect.x1 + w, rect.z1 + w);
        if cooling && halo.contains(chunk) {
            return HandoffDecision::Stay;
        }
        HandoffDecision::HandOff {
            target,
            forced: cooling,
        }
    }

    /// Positions anywhere in the world, with many on or just beside a limit.
    fn coordinate() -> impl Strategy<Value = f64> {
        prop_oneof![
            -40.0..1600.0,
            (0..200i32, -1..=1i64).prop_map(|(k, ulps)| {
                let limit = f64::from(k * 8 + 8);
                f64::from_bits(limit.to_bits().wrapping_add_signed(ulps))
            }),
        ]
    }

    proptest! {
        #[test]
        fn matches_the_spec_on_floats(
            use_brick: bool,
            shard in 0..9u8,
            x in coordinate(),
            z in coordinate(),
            last_transfer in proptest::option::of(0..300u64),
            now in 0..300u64,
            forced: bool,
        ) {
            let layout = if use_brick { brick() } else { grid() };
            let rules = HandoffRules::new(&seams()).unwrap();
            let root = HandoffRoot {
                shard: ShardId(shard),
                x,
                z,
                last_transfer: last_transfer.map(Tick),
                forced,
            };
            prop_assert_eq!(
                layout.handoff(&rules, &root, Tick(now)).unwrap(),
                by_the_spec(&layout, &root, Tick(now))
            );
        }
    }
}
