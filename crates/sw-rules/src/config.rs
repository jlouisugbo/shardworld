use serde::Deserialize;
use sw_core::{ConfigError, ValidatedConfig};
use sw_world::EntityKind;

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RulesConfig {
    pub gravity_mob: f64,
    pub gravity_item: f64,
    pub gravity_arrow: f64,
    pub gravity_pearl: f64,
    pub drag_vertical: f64,
    pub drag_horizontal_air: f64,
    pub ground_friction: f64,
    pub drag_projectile: f64,
    pub walk_speed: f64,
    pub sprint_speed: f64,
    pub air_control: f64,
    pub jump_velocity: f64,
    pub step_height: f64,
    pub sweep_step: f64,
    pub safe_fall_distance: f64,
    pub fall_damage_per_block: f64,
    pub melee_range: f64,
    pub player_melee_damage: f64,
    pub zombie_melee_damage: f64,
    pub skeleton_melee_damage: f64,
    pub knockback_horizontal: f64,
    pub knockback_vertical: f64,
    pub hurt_invulnerable_ticks: u32,
    pub mob_attack_cooldown: u32,
    pub respawn_x: f64,
    pub respawn_z: f64,
    pub respawn_fallback_y: f64,
    pub arrow_speed: f64,
    pub arrow_damage_factor: f64,
    pub arrow_owner_grace_ticks: u64,
    pub arrow_stuck_lifetime: u64,
    pub pearl_speed: f64,
    pub pearl_damage: f64,
    pub pearl_cooldown: u32,
    pub bow_cooldown: u32,
    pub pickup_radius_h: f64,
    pub pickup_radius_v: f64,
    pub item_pickup_delay: u32,
    pub tnt_power: f64,
    pub tnt_fuse: u32,
    pub chain_fuse_min: u32,
    pub chain_fuse_max: u32,
    pub explosion_ray_step: f64,
    pub explosion_step_decay: f64,
    pub explosion_exposure_samples: u32,
    pub falling_check_delay: u64,
    pub crop_growth_chance: f64,
    pub fire_burnout_chance: f64,
    pub fire_spread_chance: f64,
    pub leaf_decay_chance: f64,
    pub leaf_decay_radius: i32,
    pub hostile_sight: f64,
    pub retarget_interval: u64,
    pub path_recompute_interval: u64,
    pub path_node_budget: u32,
    pub max_drop_height: i32,
    pub zombie_speed: f64,
    pub skeleton_speed: f64,
    pub cow_speed: f64,
    pub sheep_speed: f64,
    pub flee_speed_factor: f64,
    pub flee_ticks: u32,
    pub wander_chance: f64,
    pub wander_radius: i32,
    pub zombie_attack_range: f64,
    pub skeleton_shoot_range: f64,
    pub skeleton_keep_distance: f64,
    pub activation_range: f64,
    pub ai_inactive_interval: u64,
    pub spawn_interval_ticks: u64,
    pub passive_spawn_interval_ticks: u64,
    pub spawn_attempts_per_player: u32,
    pub spawn_area_radius_chunks: i32,
    pub spawn_min_distance: f64,
    pub spawn_max_distance: f64,
    pub despawn_far: f64,
    pub despawn_random_min: f64,
    pub despawn_random_chance: f64,
    pub rail_max_speed: f64,
    pub rail_push_accel: f64,
    pub rail_slope_accel: f64,
    pub leash_follow_distance: f64,
    pub leash_max_distance: f64,
}

impl RulesConfig {
    pub fn from_validated(cfg: &ValidatedConfig) -> Result<Self, ConfigError> {
        cfg.ext_section("rules")?
            .ok_or_else(|| ConfigError::Schema("[rules] missing".into()))
    }

    pub fn validate(&self, cfg: &ValidatedConfig) -> Result<(), ConfigError> {
        let limits = &cfg.limits;
        if self.melee_range > limits.interaction_radius {
            return Err(ConfigError::Schema(format!(
                "melee_range {} > interaction_radius {}",
                self.melee_range, limits.interaction_radius
            )));
        }
        if self.arrow_speed > limits.max_entity_speed {
            return Err(ConfigError::Schema(format!(
                "arrow_speed {} > max_entity_speed {}",
                self.arrow_speed, limits.max_entity_speed
            )));
        }
        if self.pearl_speed > limits.max_entity_speed {
            return Err(ConfigError::Schema(format!(
                "pearl_speed {} > max_entity_speed {}",
                self.pearl_speed, limits.max_entity_speed
            )));
        }
        if self.tnt_power * 2.0 > limits.max_explosion_radius {
            return Err(ConfigError::Schema(format!(
                "tnt_power*2 {} > max_explosion_radius {}",
                self.tnt_power * 2.0,
                limits.max_explosion_radius
            )));
        }
        if self.chain_fuse_min > self.chain_fuse_max {
            return Err(ConfigError::Schema(format!(
                "chain_fuse_min {} > chain_fuse_max {}",
                self.chain_fuse_min, self.chain_fuse_max
            )));
        }
        for (name, count) in [
            (
                "explosion_exposure_samples",
                self.explosion_exposure_samples.into(),
            ),
            ("retarget_interval", self.retarget_interval),
            ("path_recompute_interval", self.path_recompute_interval),
            ("ai_inactive_interval", self.ai_inactive_interval),
            ("spawn_interval_ticks", self.spawn_interval_ticks),
            (
                "passive_spawn_interval_ticks",
                self.passive_spawn_interval_ticks,
            ),
        ] {
            if count == 0 {
                return Err(ConfigError::Schema(format!("{name} must be > 0")));
            }
        }
        for (name, radius) in [
            ("leaf_decay_radius", self.leaf_decay_radius),
            ("wander_radius", self.wander_radius),
            ("spawn_area_radius_chunks", self.spawn_area_radius_chunks),
        ] {
            if radius < 0 {
                return Err(ConfigError::Schema(format!("{name} must be >= 0")));
            }
        }
        for (name, value) in [
            ("walk_speed", self.walk_speed),
            ("sprint_speed", self.sprint_speed),
            ("arrow_speed", self.arrow_speed),
            ("pearl_speed", self.pearl_speed),
            ("zombie_speed", self.zombie_speed),
            ("skeleton_speed", self.skeleton_speed),
            ("cow_speed", self.cow_speed),
            ("sheep_speed", self.sheep_speed),
            ("rail_max_speed", self.rail_max_speed),
            ("sweep_step", self.sweep_step),
            ("tnt_power", self.tnt_power),
            ("explosion_ray_step", self.explosion_ray_step),
        ] {
            validate_positive(name, value)?;
        }
        for (name, value) in [
            ("crop_growth_chance", self.crop_growth_chance),
            ("fire_burnout_chance", self.fire_burnout_chance),
            ("fire_spread_chance", self.fire_spread_chance),
            ("leaf_decay_chance", self.leaf_decay_chance),
            ("wander_chance", self.wander_chance),
            ("despawn_random_chance", self.despawn_random_chance),
        ] {
            validate_chance(name, value)?;
        }
        Ok(())
    }

    pub(crate) fn gravity_for(&self, kind: EntityKind) -> f64 {
        match kind {
            EntityKind::Player
            | EntityKind::Zombie
            | EntityKind::Skeleton
            | EntityKind::Cow
            | EntityKind::Sheep => self.gravity_mob,
            EntityKind::Item
            | EntityKind::PrimedTnt
            | EntityKind::Minecart
            | EntityKind::FallingBlock => self.gravity_item,
            EntityKind::Arrow => self.gravity_arrow,
            EntityKind::Pearl => self.gravity_pearl,
        }
    }

    /// Walking speed of a mob; kinds that never steer themselves have speed 0.
    pub(crate) fn mob_speed(&self, kind: EntityKind) -> f64 {
        match kind {
            EntityKind::Zombie => self.zombie_speed,
            EntityKind::Skeleton => self.skeleton_speed,
            EntityKind::Cow => self.cow_speed,
            EntityKind::Sheep => self.sheep_speed,
            EntityKind::Player
            | EntityKind::Item
            | EntityKind::Arrow
            | EntityKind::Pearl
            | EntityKind::PrimedTnt
            | EntityKind::Minecart
            | EntityKind::FallingBlock => 0.0,
        }
    }

    /// Melee damage; kinds that never attack deal 0.
    pub(crate) fn melee_damage(&self, kind: EntityKind) -> f64 {
        match kind {
            EntityKind::Player => self.player_melee_damage,
            EntityKind::Zombie => self.zombie_melee_damage,
            EntityKind::Skeleton => self.skeleton_melee_damage,
            EntityKind::Cow
            | EntityKind::Sheep
            | EntityKind::Item
            | EntityKind::Arrow
            | EntityKind::Pearl
            | EntityKind::PrimedTnt
            | EntityKind::Minecart
            | EntityKind::FallingBlock => 0.0,
        }
    }
}

fn validate_positive(name: &str, v: f64) -> Result<(), ConfigError> {
    if v.is_finite() && v > 0.0 {
        Ok(())
    } else {
        Err(ConfigError::Schema(format!("{name} must be > 0")))
    }
}

fn validate_chance(name: &str, v: f64) -> Result<(), ConfigError> {
    if (0.0..=1.0).contains(&v) {
        Ok(())
    } else {
        Err(ConfigError::Schema(format!("{name} must be in [0,1]")))
    }
}

#[cfg(test)]
mod tests {
    use crate::testutil::config;

    use super::*;

    fn rejected(change: impl FnOnce(&mut RulesConfig)) -> bool {
        let cfg = config();
        let mut rules = RulesConfig::from_validated(&cfg).unwrap();
        change(&mut rules);
        rules.validate(&cfg).is_err()
    }

    #[test]
    fn default_rules_are_valid() {
        assert!(!rejected(|_| {}));
    }

    #[test]
    fn out_of_range_rules_are_rejected() {
        assert!(rejected(|r| r.melee_range = 6.5));
        assert!(rejected(|r| r.arrow_speed = 4.5));
        assert!(rejected(|r| r.pearl_speed = 4.5));
        assert!(rejected(|r| r.tnt_power = 5.0));
        assert!(rejected(|r| r.chain_fuse_min = r.chain_fuse_max + 1));
        assert!(rejected(|r| r.sweep_step = 0.0));
        assert!(rejected(|r| r.cow_speed = f64::NAN));
        assert!(rejected(|r| r.wander_chance = 1.5));
        assert!(rejected(|r| r.spawn_interval_ticks = 0));
    }
}
