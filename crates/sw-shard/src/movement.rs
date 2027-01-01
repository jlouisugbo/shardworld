//! Decides whether a move reported by a client is plausible.

use sw_core::{BlockPos, ChunkPos, Tick, ValidatedConfig};
use sw_world::DVec3;
use thiserror::Error;

/// The same per-packet limit as the official server.
const MAX_STEP_BLOCKS: f64 = 10.0;
/// Moves held up by the network arrive together. This is how much delay we forgive.
const MAX_BURST_SECONDS: f64 = 1.0;
const PLAYER_HEIGHT: f64 = 1.8;
const PLAYER_HALF_WIDTH: f64 = 0.3;
const FLIGHT_CEILING: f64 = 4096.0;
/// Players may drop this far below the world before they are put back.
const VOID_DEPTH: f64 = 64.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub pos: DVec3,
    pub yaw: f32,
    pub pitch: f32,
    pub on_ground: bool,
}

impl Pose {
    pub fn chunk(&self) -> ChunkPos {
        ChunkPos::containing(self.pos.x, self.pos.z)
    }

    /// Whether a standing player's body is partly inside a block.
    pub(crate) fn touches(&self, block: BlockPos) -> bool {
        let overlaps = |low: f64, high: f64, block: i32| {
            low < f64::from(block) + 1.0 && high > f64::from(block)
        };
        let DVec3 { x, y, z } = self.pos;
        overlaps(x - PLAYER_HALF_WIDTH, x + PLAYER_HALF_WIDTH, block.x)
            && overlaps(y, y + PLAYER_HEIGHT, block.y)
            && overlaps(z - PLAYER_HALF_WIDTH, z + PLAYER_HALF_WIDTH, block.z)
    }
}

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum MoveError {
    #[error("the position or rotation is not a finite number")]
    NotFinite,
    #[error("the position is outside the world")]
    OutsideWorld,
    #[error("the player fell out of the world")]
    FellOut,
    #[error("the player moved too far at once")]
    TooFast,
}

/// Checks moves against a distance allowance that refills at the maximum speed.
///
/// Time is counted in ticks, so the answer does not depend on how fast the ticks run.
#[derive(Debug, PartialEq)]
pub struct MoveChecker {
    allowance: f64,
    refilled: Tick,
}

impl MoveChecker {
    pub fn new(cfg: &ValidatedConfig, now: Tick) -> Self {
        Self {
            allowance: max_allowance(cfg),
            refilled: now,
        }
    }

    pub fn check(
        &mut self,
        from: &Pose,
        to: &Pose,
        now: Tick,
        cfg: &ValidatedConfig,
    ) -> Result<(), MoveError> {
        let DVec3 { x, y, z } = to.pos;
        if ![x, y, z].into_iter().all(f64::is_finite)
            || !to.yaw.is_finite()
            || !to.pitch.is_finite()
        {
            return Err(MoveError::NotFinite);
        }
        let size = f64::from(cfg.world.size_blocks);
        if !(0.0..size).contains(&x) || !(0.0..size).contains(&z) || y > FLIGHT_CEILING {
            return Err(MoveError::OutsideWorld);
        }
        if y < f64::from(cfg.world.min_y) - VOID_DEPTH {
            return Err(MoveError::FellOut);
        }

        let refill = now.since(self.refilled) as f64 * cfg.limits.max_entity_speed;
        self.refilled = now;
        self.allowance = (self.allowance + refill).min(max_allowance(cfg));
        let distance = to.pos.sub(from.pos).length();
        if distance > MAX_STEP_BLOCKS || distance > self.allowance {
            return Err(MoveError::TooFast);
        }
        self.allowance -= distance;
        Ok(())
    }
}

fn max_allowance(cfg: &ValidatedConfig) -> f64 {
    cfg.limits.max_entity_speed * f64::from(cfg.world.tick_rate_tps) * MAX_BURST_SECONDS
}

#[cfg(test)]
mod tests {
    use super::*;
    use sw_core::Config;

    fn config() -> ValidatedConfig {
        Config::from_toml_str(include_str!("../../../config/default.toml"))
            .unwrap()
            .validate()
            .unwrap()
    }

    fn at(x: f64, y: f64, z: f64) -> Pose {
        Pose {
            pos: DVec3::new(x, y, z),
            yaw: 0.0,
            pitch: 0.0,
            on_ground: true,
        }
    }

    fn check_one(from: Pose, to: Pose) -> Result<(), MoveError> {
        let (cfg, now) = (config(), Tick(7));
        MoveChecker::new(&cfg, now).check(&from, &to, now, &cfg)
    }

    #[test]
    fn accepts_normal_steps() {
        assert_eq!(check_one(at(8.0, 0.0, 8.0), at(8.3, 0.4, 8.0)), Ok(()));
    }

    #[test]
    fn rejects_positions_that_make_no_sense() {
        let from = at(8.0, 0.0, 8.0);
        let mut spinning = from;
        spinning.yaw = f32::INFINITY;
        for (to, error) in [
            (at(f64::NAN, 0.0, 8.0), MoveError::NotFinite),
            (spinning, MoveError::NotFinite),
            (at(-0.1, 0.0, 8.0), MoveError::OutsideWorld),
            (at(8.0, 0.0, 4608.0), MoveError::OutsideWorld),
            (at(8.0, 5000.0, 8.0), MoveError::OutsideWorld),
            (at(8.0, -129.0, 8.0), MoveError::FellOut),
            (at(18.1, 0.0, 8.0), MoveError::TooFast),
        ] {
            assert_eq!(check_one(from, to), Err(error), "{to:?}");
        }
    }

    #[test]
    fn limits_sustained_speed_but_forgives_a_short_burst() {
        let (cfg, start) = (config(), Tick(7));
        let mut checker = MoveChecker::new(&cfg, start);
        let step = |i: u32| at(100.0 + f64::from(i) * 8.0, 0.0, 8.0);

        // 80 blocks per second are allowed, so 10 steps of 8 blocks may arrive at once.
        for i in 0..10 {
            assert_eq!(checker.check(&step(i), &step(i + 1), start, &cfg), Ok(()));
        }
        assert_eq!(
            checker.check(&step(10), &step(11), start, &cfg),
            Err(MoveError::TooFast)
        );
        let later = Tick(start.0 + 2);
        assert_eq!(checker.check(&step(10), &step(11), later, &cfg), Ok(()));
    }
}
