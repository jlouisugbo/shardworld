//! Runs the verified handoff operations on real entities across several in-memory shards.

use std::collections::BTreeMap;

use proptest::prelude::*;
use sw_core::{
    Config, EntityId, HandoffDecision, HandoffRoot, HandoffRules, Layout, LayoutKind, ShardId,
    Tick, ValidatedConfig,
};
use sw_verified::handoff::{DetachError, Owned, ReceiveError};
use sw_world::{
    DVec3, Entity, EntityKind, EntityKindTable, EntityLookup, group_members, group_root,
};

const SHARDS: u8 = 9;
const WORLD_BLOCKS: f64 = 192.0;

struct InShard<'a>(&'a Owned<Entity>);

impl EntityLookup for InShard<'_> {
    fn entity(&self, id: EntityId) -> Option<&Entity> {
        self.0.get(id.0)
    }
}

struct Transfer {
    target: ShardId,
    group: Vec<(u64, Entity)>,
}

struct Cluster {
    layout: Layout,
    rules: HandoffRules,
    kinds: EntityKindTable,
    now: Tick,
    shards: Vec<Owned<Entity>>,
    in_flight: Vec<Transfer>,
    /// What the shards and transfers should hold between them.
    census: BTreeMap<u64, Entity>,
    transfers: usize,
}

impl Cluster {
    /// 3x3 shards of 4 chunks, so entities cross seams often.
    fn new() -> Self {
        let cfg: ValidatedConfig =
            Config::from_toml_str(include_str!("../../../config/default.toml"))
                .unwrap()
                .validate()
                .unwrap();
        Self {
            layout: Layout::new(LayoutKind::Grid, 12, 4, 3, 3, 0).unwrap(),
            rules: HandoffRules::new(&cfg.cfg.seams).unwrap(),
            kinds: EntityKindTable::from_config(&cfg).unwrap(),
            now: Tick::ZERO,
            shards: (0..SHARDS).map(|_| Owned::new()).collect(),
            in_flight: Vec::new(),
            census: BTreeMap::new(),
            transfers: 0,
        }
    }

    fn owner(&self, id: u64) -> Option<usize> {
        self.shards.iter().position(|s| s.get(id).is_some())
    }

    fn spawn(&mut self, id: u64, kind: EntityKind, x: f64, z: f64) {
        let shard = self
            .layout
            .shard_of(sw_core::ChunkPos::containing(x, z))
            .unwrap();
        let entity = Entity::new(EntityId(id), kind, DVec3::new(x, 64.0, z), &self.kinds);
        assert!(self.census.insert(id, entity.clone()).is_none());
        self.shards[shard.index()].spawn(id, entity).unwrap();
    }

    fn edit(&mut self, shard: usize, id: u64, change: impl FnOnce(&mut Entity)) {
        let mut entity = self.shards[shard].get(id).unwrap().clone();
        change(&mut entity);
        self.census.insert(id, entity.clone());
        self.shards[shard].update(id, entity).unwrap();
    }

    /// Links two entities of one shard, unless that would make a cycle.
    fn attach(&mut self, child: u64, parent: u64, leash: bool) {
        let Some(shard) = self.owner(child) else {
            return;
        };
        let lookup = InShard(&self.shards[shard]);
        let (c, p) = (EntityId(child), EntityId(parent));
        if lookup.entity(p).is_none() || group_root(p, &lookup) == group_root(c, &lookup) {
            return;
        }
        let entity = lookup.entity(c).unwrap();
        if entity.vehicle.is_some() || entity.leash_holder.is_some() {
            return;
        }
        self.edit(shard, child, |e| {
            if leash {
                e.leash_holder = Some(p);
            } else {
                e.vehicle = Some(p);
            }
        });
        self.edit(shard, parent, |e| {
            if leash {
                e.leashed.push(c);
            } else {
                e.passengers.push(c);
            }
        });
    }

    /// Moves a whole group, as the simulation of its owner would.
    fn walk(&mut self, id: u64, dx: f64, dz: f64) {
        let Some(shard) = self.owner(id) else {
            return;
        };
        let clamp = |v: f64| v.clamp(0.0, WORLD_BLOCKS - 1e-6);
        let lookup = InShard(&self.shards[shard]);
        for member in group_members(group_root(EntityId(id), &lookup), &lookup) {
            self.edit(shard, member.0, |e| {
                e.pos.x = clamp(e.pos.x + dx);
                e.pos.z = clamp(e.pos.z + dz);
            });
        }
    }

    fn classify(&mut self, forced: Option<u64>) {
        for shard in 0..self.shards.len() {
            for &id in self.census.clone().keys() {
                self.hand_off(shard, EntityId(id), forced == Some(id));
            }
        }
        self.now = self.now.plus(20);
    }

    fn hand_off(&mut self, shard: usize, root: EntityId, forced: bool) {
        let lookup = InShard(&self.shards[shard]);
        let Some(entity) = lookup.entity(root) else {
            return;
        };
        if group_root(root, &lookup) != root {
            return;
        }
        let from = HandoffRoot {
            shard: ShardId(shard as u8),
            x: entity.pos.x,
            z: entity.pos.z,
            last_transfer: entity.last_transfer,
            forced,
        };
        let decision = self.layout.handoff(&self.rules, &from, self.now).unwrap();
        let HandoffDecision::HandOff { target, .. } = decision else {
            return;
        };
        let ids: Vec<u64> = group_members(root, &lookup).iter().map(|m| m.0).collect();
        let now = self.now;
        for &id in &ids {
            self.edit(shard, id, |e| e.last_transfer = Some(now));
        }
        let group = self.shards[shard].detach(&ids).unwrap();
        assert!(group.iter().map(|(id, _)| *id).eq(ids));
        self.in_flight.push(Transfer { target, group });
        self.transfers += 1;
    }

    fn deliver(&mut self, index: usize) {
        if !self.in_flight.is_empty() {
            let Transfer { target, group } =
                self.in_flight.swap_remove(index % self.in_flight.len());
            self.shards[target.index()].receive(group).unwrap();
        }
    }

    fn remove(&mut self, id: u64) {
        if let Some(shard) = self.owner(id) {
            assert_eq!(self.shards[shard].remove(id), self.census.remove(&id));
        }
    }

    fn check_census(&self) {
        let owned: usize = self.shards.iter().map(Owned::len).sum();
        let travelling: usize = self.in_flight.iter().map(|t| t.group.len()).sum();
        assert_eq!(owned + travelling, self.census.len());
        for (&id, expected) in &self.census {
            let in_shards = self.shards.iter().filter_map(|s| s.get(id));
            let in_flight = self.in_flight.iter().flat_map(|t| &t.group);
            let found: Vec<&Entity> = in_shards
                .chain(in_flight.filter(|(i, _)| *i == id).map(|(_, e)| e))
                .collect();
            assert_eq!(found, [expected]);
        }
    }
}

#[derive(Clone, Debug)]
enum Op {
    Spawn(f64, f64),
    Attach(usize, usize, bool),
    Walk(usize, f64, f64),
    Classify(Option<usize>),
    Deliver(usize),
    Remove(usize),
}

fn op() -> impl Strategy<Value = Op> {
    let place = 0.0..WORLD_BLOCKS;
    let step = -30.0..30.0f64;
    prop_oneof![
        2 => (place.clone(), place).prop_map(|(x, z)| Op::Spawn(x, z)),
        2 => any::<(usize, usize, bool)>().prop_map(|(a, b, leash)| Op::Attach(a, b, leash)),
        6 => (any::<usize>(), step.clone(), step).prop_map(|(i, x, z)| Op::Walk(i, x, z)),
        4 => proptest::option::of(any::<usize>()).prop_map(Op::Classify),
        3 => any::<usize>().prop_map(Op::Deliver),
        1 => any::<usize>().prop_map(Op::Remove),
    ]
}

proptest! {
    #[test]
    fn census_holds_under_random_play(ops in proptest::collection::vec(op(), 1..150)) {
        let mut cluster = Cluster::new();
        let mut next_id = 0;
        for op in ops {
            let live: Vec<u64> = cluster.census.keys().copied().collect();
            let pick = |i: usize| (!live.is_empty()).then(|| live[i % live.len()]);
            match op {
                Op::Spawn(x, z) => {
                    cluster.spawn(next_id, EntityKind::Cow, x, z);
                    next_id += 1;
                }
                Op::Attach(a, b, leash) => {
                    if let (Some(a), Some(b)) = (pick(a), pick(b)) {
                        cluster.attach(a, b, leash);
                    }
                }
                Op::Walk(i, dx, dz) => {
                    if let Some(id) = pick(i) {
                        cluster.walk(id, dx, dz);
                    }
                }
                Op::Classify(forced) => cluster.classify(forced.and_then(pick)),
                Op::Deliver(i) => cluster.deliver(i),
                Op::Remove(i) => {
                    if let Some(id) = pick(i) {
                        cluster.remove(id);
                    }
                }
            }
            cluster.check_census();
        }
    }
}

const CART: u64 = 1;
const RIDER: u64 = 2;
const COW: u64 = 3;

/// A cart with a rider who leads a cow, all just west of the seam at x = 64.
fn cart_with_rider_and_cow() -> Cluster {
    let mut cluster = Cluster::new();
    cluster.spawn(CART, EntityKind::Minecart, 60.0, 30.0);
    cluster.spawn(RIDER, EntityKind::Player, 60.0, 30.0);
    cluster.spawn(COW, EntityKind::Cow, 58.0, 30.0);
    cluster.attach(RIDER, CART, false);
    cluster.attach(COW, RIDER, true);
    cluster
}

#[test]
fn a_group_crosses_whole_and_only_past_hysteresis() {
    let mut cluster = cart_with_rider_and_cow();
    cluster.walk(CART, 11.0, 0.0);
    cluster.classify(None);
    assert_eq!(cluster.transfers, 0);

    cluster.walk(CART, 1.0, 0.0);
    cluster.classify(None);
    assert_eq!(cluster.transfers, 1);
    assert!(
        [CART, RIDER, COW]
            .iter()
            .all(|&id| cluster.owner(id).is_none())
    );
    cluster.check_census();

    cluster.deliver(0);
    assert!(
        [CART, RIDER, COW]
            .iter()
            .all(|&id| cluster.owner(id) == Some(1))
    );
    cluster.check_census();
}

#[test]
fn a_refused_operation_changes_nothing() {
    let mut a = Owned::new();
    for id in [1, 2, 3] {
        a.spawn(id, id * 10).unwrap();
    }
    assert_eq!(a.spawn(2, 99), Err(99));
    assert_eq!(a.update(4, 99), Err(99));
    assert_eq!(a.remove(4), None);
    assert_eq!(a.detach(&[1, 4]), Err(DetachError::NotOwned(4)));
    assert_eq!(a.detach(&[2, 1]), Err(DetachError::NotAscending));
    assert_eq!(a.detach(&[1, 1]), Err(DetachError::NotAscending));
    for (group, error) in [
        (vec![(4, 0), (4, 1)], ReceiveError::NotAscending),
        (vec![(0, 0), (3, 1)], ReceiveError::AlreadyOwned(3)),
    ] {
        assert_eq!(a.receive(group.clone()), Err((error, group)));
    }
    assert_eq!(a.len(), 3);
    assert!([1, 2, 3].iter().all(|&id| a.get(id) == Some(&(id * 10))));
}

/// Why links must drop repeated envelopes: a shard can only recognise a duplicate transfer while
/// it still owns the entity.
#[test]
fn a_late_duplicate_is_only_refused_while_the_entity_is_still_there() {
    let mut b = Owned::new();
    let transfer = vec![(7, "cow")];
    b.receive(transfer.clone()).unwrap();
    assert!(b.receive(transfer.clone()).is_err());

    let mut c = Owned::new();
    c.receive(b.detach(&[7]).unwrap()).unwrap();
    b.receive(transfer).unwrap();
    assert!(b.get(7).is_some() && c.get(7).is_some());
}

/// `group_members` puts a leashed entity that also rides something in two groups, so moving
/// one group splits the other. The second transfer cannot copy the shared entity.
#[test]
fn an_entity_in_two_groups_is_never_copied() {
    let mut cluster = Cluster::new();
    cluster.spawn(CART, EntityKind::Minecart, 60.0, 30.0);
    cluster.spawn(RIDER, EntityKind::Player, 60.0, 30.0);
    cluster.spawn(COW, EntityKind::Cow, 60.0, 30.0);
    cluster.edit(0, CART, |e| e.passengers.push(EntityId(COW)));
    cluster.edit(0, RIDER, |e| e.leashed.push(EntityId(COW)));
    cluster.edit(0, COW, |e| {
        e.vehicle = Some(EntityId(CART));
        e.leash_holder = Some(EntityId(RIDER));
    });
    let members = |cluster: &Cluster, root: u64| -> Vec<u64> {
        group_members(EntityId(root), &InShard(&cluster.shards[0]))
            .iter()
            .map(|id| id.0)
            .collect()
    };
    let (cart_group, player_group) = (members(&cluster, CART), members(&cluster, RIDER));
    assert_eq!(cart_group, [CART, COW]);
    assert_eq!(player_group, [RIDER, COW]);

    cluster.shards[0].detach(&cart_group).unwrap();
    assert_eq!(
        cluster.shards[0].detach(&player_group),
        Err(DetachError::NotOwned(COW))
    );
}
