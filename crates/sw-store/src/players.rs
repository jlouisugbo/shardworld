use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use bincode::serde::{decode_from_slice, encode_to_vec};
use serde::{Deserialize, Serialize};
use sw_core::{EntityId, ShardId, Tick};
use sw_world::{DVec3, Entity, ItemStack};

use crate::error::StoreError;

static MEM_FAIL_NEXT: AtomicBool = AtomicBool::new(false);

#[allow(dead_code)]
#[cfg(test)]
pub fn mem_fail_next_checkpoint() {
    MEM_FAIL_NEXT.store(true, Ordering::SeqCst);
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlayerRecord {
    pub player: EntityId,
    pub account_id: u64,
    pub name: String,
    pub pos: DVec3,
    pub health: f64,
    pub inventory: Vec<Option<ItemStack>>,
    pub last_shard: ShardId,
    pub tick: Tick,
    pub entity: Vec<u8>,
}

impl PlayerRecord {
    pub fn from_entity(
        entity: &Entity,
        account_id: u64,
        name: &str,
        last_shard: ShardId,
        tick: Tick,
    ) -> Result<Self, StoreError> {
        let entity_bytes = encode_to_vec(entity, bincode::config::standard())
            .map_err(|e| StoreError::Codec(e.to_string()))?;
        Ok(Self {
            player: entity.id,
            account_id,
            name: name.to_string(),
            pos: entity.pos,
            health: entity.health,
            inventory: entity.inventory.clone(),
            last_shard,
            tick,
            entity: entity_bytes,
        })
    }

    pub fn decode_entity(&self) -> Result<Entity, StoreError> {
        decode_from_slice(&self.entity, bincode::config::standard())
            .map(|(entity, _)| entity)
            .map_err(|e| StoreError::Codec(e.to_string()))
    }
}

pub trait PlayerStore: Send + Sync {
    fn save_checkpoint(
        &self,
        shard: ShardId,
        tick: Tick,
        players: &[PlayerRecord],
    ) -> Result<(), StoreError>;
    fn load_checkpoint(&self, shard: ShardId, tick: Tick) -> Result<Vec<PlayerRecord>, StoreError>;
    fn load_latest(&self, player: EntityId) -> Result<Option<PlayerRecord>, StoreError>;
    fn gc_checkpoints_before(&self, tick: Tick) -> Result<(), StoreError>;
}

#[derive(Default)]
struct MemPlayerData {
    players: BTreeMap<i64, PlayerRecord>,
    inventories: BTreeMap<(i64, i16), (i16, i16)>,
    checkpoints: BTreeMap<(i64, i16, i64), Vec<u8>>,
}

fn mem_player_data() -> &'static Mutex<MemPlayerData> {
    static DATA: std::sync::OnceLock<Mutex<MemPlayerData>> = std::sync::OnceLock::new();
    DATA.get_or_init(|| Mutex::new(MemPlayerData::default()))
}

pub struct MemPlayerStore;

impl MemPlayerStore {
    pub fn new() -> Self {
        Self
    }
}

impl Default for MemPlayerStore {
    fn default() -> Self {
        Self::new()
    }
}

impl PlayerStore for MemPlayerStore {
    fn save_checkpoint(
        &self,
        shard: ShardId,
        tick: Tick,
        players: &[PlayerRecord],
    ) -> Result<(), StoreError> {
        if MEM_FAIL_NEXT.swap(false, Ordering::SeqCst) {
            return Err(StoreError::TestHook);
        }
        let mut data = mem_player_data().lock().expect("mem players");
        for record in players {
            let pid = record.player.0 as i64;
            data.players.insert(pid, record.clone());
            data.inventories
                .retain(|(player_id, _), _| *player_id != pid);
            for (slot, stack) in record.inventory.iter().enumerate() {
                if let Some(stack) = stack {
                    data.inventories.insert(
                        (pid, slot as i16),
                        (stack.kind.0 as i16, stack.count as i16),
                    );
                }
            }
            data.checkpoints
                .insert((tick.0 as i64, shard.0 as i16, pid), record.entity.clone());
        }
        Ok(())
    }

    fn load_checkpoint(&self, shard: ShardId, tick: Tick) -> Result<Vec<PlayerRecord>, StoreError> {
        let entries: Vec<(i64, Vec<u8>)> = mem_player_data()
            .lock()
            .expect("mem checkpoints")
            .checkpoints
            .iter()
            .filter_map(|((cp_tick, cp_shard, pid), entity)| {
                if *cp_tick == tick.0 as i64 && *cp_shard == shard.0 as i16 {
                    Some((*pid, entity.clone()))
                } else {
                    None
                }
            })
            .collect();
        let mut out = Vec::new();
        for (pid, entity) in entries {
            if let Some(record) = self.reconstruct(pid, tick, entity)? {
                out.push(record);
            }
        }
        out.sort_by_key(|r| r.player);
        Ok(out)
    }

    fn load_latest(&self, player: EntityId) -> Result<Option<PlayerRecord>, StoreError> {
        Ok(mem_player_data()
            .lock()
            .expect("mem players")
            .players
            .get(&(player.0 as i64))
            .cloned())
    }

    fn gc_checkpoints_before(&self, tick: Tick) -> Result<(), StoreError> {
        mem_player_data()
            .lock()
            .expect("mem checkpoints")
            .checkpoints
            .retain(|(cp_tick, _, _), _| *cp_tick >= tick.0 as i64);
        Ok(())
    }
}

impl MemPlayerStore {
    fn reconstruct(
        &self,
        pid: i64,
        tick: Tick,
        entity: Vec<u8>,
    ) -> Result<Option<PlayerRecord>, StoreError> {
        let live = &mem_player_data().lock().expect("mem players").players;
        let Some(base) = live.get(&pid) else {
            return Ok(None);
        };
        Ok(Some(PlayerRecord {
            player: base.player,
            account_id: base.account_id,
            name: base.name.clone(),
            pos: base.pos,
            health: base.health,
            inventory: base.inventory.clone(),
            last_shard: base.last_shard,
            tick,
            entity,
        }))
    }
}

#[cfg(feature = "postgres")]
pub struct PgPlayerStore {
    client: Mutex<postgres::Client>,
}

#[cfg(feature = "postgres")]
impl PgPlayerStore {
    pub fn connect(url: &str) -> Result<Self, StoreError> {
        let mut client = postgres::Client::connect(url, postgres::NoTls)
            .map_err(|e| StoreError::Postgres(e.to_string()))?;
        client
            .batch_execute(
                "CREATE TABLE IF NOT EXISTS players (
                  player_id BIGINT PRIMARY KEY, account_id BIGINT NOT NULL, name TEXT NOT NULL,
                  x DOUBLE PRECISION NOT NULL, y DOUBLE PRECISION NOT NULL, z DOUBLE PRECISION NOT NULL,
                  health DOUBLE PRECISION NOT NULL, last_shard SMALLINT NOT NULL, tick BIGINT NOT NULL,
                  entity BYTEA NOT NULL);
                CREATE TABLE IF NOT EXISTS inventories (
                  player_id BIGINT NOT NULL, slot SMALLINT NOT NULL, item SMALLINT NOT NULL, count SMALLINT NOT NULL,
                  PRIMARY KEY (player_id, slot));
                CREATE TABLE IF NOT EXISTS player_checkpoints (
                  tick BIGINT NOT NULL, shard SMALLINT NOT NULL, player_id BIGINT NOT NULL, entity BYTEA NOT NULL,
                  PRIMARY KEY (tick, player_id));",
            )
            .map_err(|e| StoreError::Postgres(e.to_string()))?;
        Ok(Self {
            client: Mutex::new(client),
        })
    }
}

#[cfg(feature = "postgres")]
impl PlayerStore for PgPlayerStore {
    fn save_checkpoint(
        &self,
        shard: ShardId,
        tick: Tick,
        players: &[PlayerRecord],
    ) -> Result<(), StoreError> {
        let mut client = self.client.lock().expect("postgres client");
        let mut txn = client
            .transaction()
            .map_err(|e| StoreError::Postgres(e.to_string()))?;
        for record in players {
            let pid = record.player.0 as i64;
            txn.execute(
                "INSERT INTO players (player_id, account_id, name, x, y, z, health, last_shard, tick, entity)
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)
                 ON CONFLICT (player_id) DO UPDATE SET
                   account_id = EXCLUDED.account_id,
                   name = EXCLUDED.name,
                   x = EXCLUDED.x,
                   y = EXCLUDED.y,
                   z = EXCLUDED.z,
                   health = EXCLUDED.health,
                   last_shard = EXCLUDED.last_shard,
                   tick = EXCLUDED.tick,
                   entity = EXCLUDED.entity",
                &[
                    &pid,
                    &(record.account_id as i64),
                    &record.name,
                    &record.pos.x,
                    &record.pos.y,
                    &record.pos.z,
                    &record.health,
                    &(record.last_shard.0 as i16),
                    &(record.tick.0 as i64),
                    &record.entity,
                ],
            )
            .map_err(|e| StoreError::Postgres(e.to_string()))?;
            txn.execute("DELETE FROM inventories WHERE player_id = $1", &[&pid])
                .map_err(|e| StoreError::Postgres(e.to_string()))?;
            for (slot, stack) in record.inventory.iter().enumerate() {
                if let Some(stack) = stack {
                    txn.execute(
                        "INSERT INTO inventories (player_id, slot, item, count) VALUES ($1,$2,$3,$4)",
                        &[
                            &pid,
                            &(slot as i16),
                            &(stack.kind.0 as i16),
                            &(stack.count as i16),
                        ],
                    )
                    .map_err(|e| StoreError::Postgres(e.to_string()))?;
                }
            }
            txn.execute(
                "INSERT INTO player_checkpoints (tick, shard, player_id, entity) VALUES ($1,$2,$3,$4)
                 ON CONFLICT (tick, player_id) DO UPDATE SET shard = EXCLUDED.shard, entity = EXCLUDED.entity",
                &[&(tick.0 as i64), &(shard.0 as i16), &pid, &record.entity],
            )
            .map_err(|e| StoreError::Postgres(e.to_string()))?;
        }
        txn.commit()
            .map_err(|e| StoreError::Postgres(e.to_string()))?;
        Ok(())
    }

    fn load_checkpoint(&self, shard: ShardId, tick: Tick) -> Result<Vec<PlayerRecord>, StoreError> {
        let mut client = self.client.lock().expect("postgres client");
        let rows = client
            .query(
                "SELECT pc.player_id, p.account_id, p.name, p.x, p.y, p.z, p.health, p.last_shard, pc.tick, pc.entity
                 FROM player_checkpoints pc
                 JOIN players p ON p.player_id = pc.player_id
                 WHERE pc.tick = $1 AND pc.shard = $2
                 ORDER BY pc.player_id",
                &[&(tick.0 as i64), &(shard.0 as i16)],
            )
            .map_err(|e| StoreError::Postgres(e.to_string()))?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let pid = row.get::<_, i64>(0);
            let inventory = load_inventory(&mut client, pid)?;
            out.push(PlayerRecord {
                player: EntityId(pid as u64),
                account_id: row.get::<_, i64>(1) as u64,
                name: row.get(2),
                pos: DVec3 {
                    x: row.get(3),
                    y: row.get(4),
                    z: row.get(5),
                },
                health: row.get(6),
                inventory,
                last_shard: ShardId(row.get::<_, i16>(7) as u8),
                tick: Tick(row.get::<_, i64>(8) as u64),
                entity: row.get(9),
            });
        }
        Ok(out)
    }

    fn load_latest(&self, player: EntityId) -> Result<Option<PlayerRecord>, StoreError> {
        let mut client = self.client.lock().expect("postgres client");
        let rows = client
            .query(
                "SELECT player_id, account_id, name, x, y, z, health, last_shard, tick, entity
                 FROM players WHERE player_id = $1",
                &[&(player.0 as i64)],
            )
            .map_err(|e| StoreError::Postgres(e.to_string()))?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        let pid = row.get::<_, i64>(0);
        let inventory = load_inventory(&mut client, pid)?;
        Ok(Some(PlayerRecord {
            player: EntityId(pid as u64),
            account_id: row.get::<_, i64>(1) as u64,
            name: row.get(2),
            pos: DVec3 {
                x: row.get(3),
                y: row.get(4),
                z: row.get(5),
            },
            health: row.get(6),
            inventory,
            last_shard: ShardId(row.get::<_, i16>(7) as u8),
            tick: Tick(row.get::<_, i64>(8) as u64),
            entity: row.get(9),
        }))
    }

    fn gc_checkpoints_before(&self, tick: Tick) -> Result<(), StoreError> {
        self.client
            .lock()
            .expect("postgres client")
            .execute(
                "DELETE FROM player_checkpoints WHERE tick < $1",
                &[&(tick.0 as i64)],
            )
            .map_err(|e| StoreError::Postgres(e.to_string()))?;
        Ok(())
    }
}

#[cfg(feature = "postgres")]
fn load_inventory(
    client: &mut postgres::Client,
    pid: i64,
) -> Result<Vec<Option<ItemStack>>, StoreError> {
    let rows = client
        .query(
            "SELECT slot, item, count FROM inventories WHERE player_id = $1 ORDER BY slot",
            &[&pid],
        )
        .map_err(|e| StoreError::Postgres(e.to_string()))?;
    let mut inventory = vec![None; 36];
    for row in rows {
        let slot = row.get::<_, i16>(0) as usize;
        if slot < inventory.len() {
            inventory[slot] = Some(ItemStack {
                kind: sw_world::ItemKind(row.get::<_, i16>(1) as u16),
                count: row.get::<_, i16>(2) as u8,
            });
        }
    }
    Ok(inventory)
}

#[cfg(test)]
mod tests {
    use sw_core::{EntityId, ShardId, Tick};
    use sw_world::{Entity, EntityKind, EntityKindTable};

    use super::*;
    use crate::PlayerStore;

    fn sample_record(id: u64) -> PlayerRecord {
        let kinds = EntityKindTable::from_config(
            &sw_core::Config::from_toml_str(include_str!("../../../config/default.toml"))
                .unwrap()
                .validate()
                .unwrap(),
        )
        .unwrap();
        let entity = Entity::new(
            EntityId(id),
            EntityKind::Player,
            DVec3::new(1.0, 64.0, 2.0),
            &kinds,
        );
        PlayerRecord::from_entity(&entity, 99, "alice", ShardId(1), Tick(5)).unwrap()
    }

    fn player_suite(make: impl Fn() -> Box<dyn PlayerStore>) {
        round_trip(&make);
        player_records_survive_restart(&make);
    }

    fn round_trip(make: &impl Fn() -> Box<dyn PlayerStore>) {
        let store = make();
        let record = sample_record(42);
        store
            .save_checkpoint(ShardId(1), Tick(10), std::slice::from_ref(&record))
            .unwrap();
        let loaded = store.load_checkpoint(ShardId(1), Tick(10)).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].player, record.player);
        assert_eq!(store.load_latest(record.player).unwrap(), Some(record));
    }

    fn checkpoint_atomic(make: &impl Fn() -> Box<dyn PlayerStore>) {
        let store = make();
        mem_fail_next_checkpoint();
        let record = sample_record(7);
        let err = store.save_checkpoint(ShardId(1), Tick(1), std::slice::from_ref(&record));
        assert!(matches!(err, Err(StoreError::TestHook)));
        assert!(store.load_latest(record.player).unwrap().is_none());
    }

    fn player_records_survive_restart(make: &impl Fn() -> Box<dyn PlayerStore>) {
        let record = sample_record(100);
        {
            let store = make();
            store
                .save_checkpoint(ShardId(2), Tick(20), std::slice::from_ref(&record))
                .unwrap();
        }
        let store = make();
        let latest = store.load_latest(record.player).unwrap().unwrap();
        assert_eq!(latest.player, record.player);
        let cp = store.load_checkpoint(ShardId(2), Tick(20)).unwrap();
        assert_eq!(cp.len(), 1);
    }

    #[test]
    fn mem_player_store_suite() {
        player_suite(|| Box::new(MemPlayerStore::new()));
        checkpoint_atomic(&|| Box::new(MemPlayerStore::new()));
    }

    #[test]
    #[cfg(feature = "postgres")]
    fn pg_player_store_suite() {
        let url = match std::env::var("SW_POSTGRES_URL") {
            Ok(url) => url,
            Err(_) => {
                eprintln!("SW_POSTGRES_URL not set; skipping pg player store suite");
                return;
            }
        };
        player_suite(|| Box::new(PgPlayerStore::connect(&url).unwrap()));
    }
}
