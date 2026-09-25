use serde::{Deserialize, Serialize};
use sw_core::{BlockPos, ChunkPos, EntityId, Tick};

use crate::block::BlockState;
use crate::item::ItemStack;
use crate::kinds::EntityKindTable;
use crate::math::{Aabb, DVec3};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum EntityKind {
    Player,
    Zombie,
    Skeleton,
    Cow,
    Sheep,
    Item,
    Arrow,
    Pearl,
    PrimedTnt,
    Minecart,
    FallingBlock,
}

impl EntityKind {
    pub const ALL: [EntityKind; 11] = [
        Self::Player,
        Self::Zombie,
        Self::Skeleton,
        Self::Cow,
        Self::Sheep,
        Self::Item,
        Self::Arrow,
        Self::Pearl,
        Self::PrimedTnt,
        Self::Minecart,
        Self::FallingBlock,
    ];

    pub fn config_key(self) -> &'static str {
        match self {
            Self::Player => "player",
            Self::Zombie => "zombie",
            Self::Skeleton => "skeleton",
            Self::Cow => "cow",
            Self::Sheep => "sheep",
            Self::Item => "item",
            Self::Arrow => "arrow",
            Self::Pearl => "pearl",
            Self::PrimedTnt => "primed_tnt",
            Self::Minecart => "minecart",
            Self::FallingBlock => "falling_block",
        }
    }

    pub fn is_mob(self) -> bool {
        matches!(
            self,
            Self::Zombie | Self::Skeleton | Self::Cow | Self::Sheep
        )
    }

    pub fn is_hostile(self) -> bool {
        matches!(self, Self::Zombie | Self::Skeleton)
    }

    pub fn is_projectile(self) -> bool {
        matches!(self, Self::Arrow | Self::Pearl)
    }

    pub fn is_awake_kind(self) -> bool {
        matches!(self, Self::Player | Self::Zombie | Self::Skeleton)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct StatusEffect {
    pub kind: u8,
    pub amplifier: u8,
    pub remaining: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Goal {
    #[default]
    Idle,
    Wander,
    Chase,
    Attack,
    Flee,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct AiState {
    pub goal: Goal,
    pub target: Option<EntityId>,
    pub path: Vec<BlockPos>,
    pub goal_ticks: u32,
    pub home: Option<BlockPos>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Cooldowns {
    pub melee: u32,
    pub bow: u32,
    pub pearl: u32,
    pub pickup_delay: u32,
    pub hurt: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Equipment {
    pub main_hand: Option<ItemStack>,
    pub armor: [Option<ItemStack>; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct PlayerInputState {
    pub move_x: f64,
    pub move_z: f64,
    pub jump: bool,
    pub sprint: bool,
    pub yaw: f64,
    pub pitch: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EntityFlags {
    pub sprinting: bool,
    pub sneaking: bool,
    pub dead: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entity {
    pub id: EntityId,
    pub kind: EntityKind,
    pub pos: DVec3,
    pub vel: DVec3,
    pub yaw: f64,
    pub pitch: f64,
    pub on_ground: bool,
    pub fall_distance: f64,
    pub health: f64,
    pub absorption: f64,
    pub effects: Vec<StatusEffect>,
    pub ai: AiState,
    pub inventory: Vec<Option<ItemStack>>,
    pub equipment: Equipment,
    pub cooldowns: Cooldowns,
    pub vehicle: Option<EntityId>,
    pub passengers: Vec<EntityId>,
    pub leash_holder: Option<EntityId>,
    pub leashed: Vec<EntityId>,
    pub owner: Option<EntityId>,
    pub age: u64,
    pub fuse: u32,
    pub item: Option<ItemStack>,
    pub block: Option<BlockState>,
    pub input: PlayerInputState,
    pub last_input_seq: u64,
    pub last_transfer: Option<Tick>,
    pub flags: EntityFlags,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum PlayerAction {
    Attack(EntityId),
    Shoot { yaw: f64, pitch: f64 },
    ThrowPearl { yaw: f64, pitch: f64 },
    Place { pos: BlockPos, state: BlockState },
    Break { pos: BlockPos },
    Mount(EntityId),
    Dismount,
    Leash(EntityId),
    Ignite { pos: BlockPos },
}

impl Entity {
    pub fn new(id: EntityId, kind: EntityKind, pos: DVec3, kinds: &EntityKindTable) -> Self {
        let max_health = kinds.info(kind).max_health;
        let inventory = if kind == EntityKind::Player {
            vec![None; 36]
        } else {
            Vec::new()
        };
        Self {
            id,
            kind,
            pos,
            vel: DVec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
            on_ground: false,
            fall_distance: 0.0,
            health: max_health,
            absorption: 0.0,
            effects: Vec::new(),
            ai: AiState::default(),
            inventory,
            equipment: Equipment::default(),
            cooldowns: Cooldowns::default(),
            vehicle: None,
            passengers: Vec::new(),
            leash_holder: None,
            leashed: Vec::new(),
            owner: None,
            age: 0,
            fuse: 0,
            item: None,
            block: None,
            input: PlayerInputState::default(),
            last_input_seq: 0,
            last_transfer: None,
            flags: EntityFlags::default(),
        }
    }

    pub fn aabb(&self, kinds: &EntityKindTable) -> Aabb {
        let info = kinds.info(self.kind);
        Aabb::from_center_bottom(self.pos, info.width, info.height)
    }

    pub fn chunk(&self) -> ChunkPos {
        ChunkPos::containing(self.pos.x, self.pos.z)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sw_core::{Config, ShardId};

    fn kind_table() -> EntityKindTable {
        let cfg = Config::from_toml_str(include_str!("../../../config/default.toml"))
            .unwrap()
            .validate()
            .unwrap();
        EntityKindTable::from_config(&cfg).expect("entity_kinds in default config")
    }

    #[test]
    fn entity_new_uses_kind_table() {
        let kinds = kind_table();
        let id = EntityId::new(ShardId(1), 1).unwrap();
        let player = Entity::new(id, EntityKind::Player, DVec3::new(0.0, 64.0, 0.0), &kinds);
        assert_eq!(player.health, kinds.info(EntityKind::Player).max_health);
        assert_eq!(player.inventory.len(), 36);

        let cow_id = EntityId::new(ShardId(1), 2).unwrap();
        let cow = Entity::new(cow_id, EntityKind::Cow, DVec3::ZERO, &kinds);
        assert_eq!(cow.health, kinds.info(EntityKind::Cow).max_health);
        assert!(cow.inventory.is_empty());
    }
}
