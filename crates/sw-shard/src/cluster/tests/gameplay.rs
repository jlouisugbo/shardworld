//! Fluids, signals, explosions and entities, mostly next to a border.
//!
//! The same things are done in a world of nine shards and in the same world as a single shard.

use sw_core::{BlockPos, EntityId, LayoutKind, ShardId, Tick};
use sw_islands::Mode;
use sw_rules::IntentCause;
use sw_world::{BlockState, DVec3, Entity, EntityKind};

use super::{GROUND, SIDE, assert_same_state, profile, small_world, start, tick};
use crate::cluster::{Cluster, Input};
use crate::gameplay::Mail;
use crate::movement::Pose;
use crate::player::{Action, PlayerId, Update, Weather};

const ALICE: PlayerId = PlayerId(1);
/// The first block east of a border.
const EAST: i32 = SIDE as i32;
const Z: i32 = 190;
const Y: i32 = GROUND as i32;

struct World(Option<Cluster>);

impl World {
    fn new(grid: i32, mode: Mode) -> Self {
        Self(Some(start(small_world(LayoutKind::Grid, grid), mode)))
    }

    /// Nine shards, and the same world as one.
    fn both() -> [Self; 2] {
        [3, 1].map(|grid| Self::new(grid, Mode::Sequential))
    }

    fn cluster(&mut self) -> &mut Cluster {
        self.0.as_mut().unwrap()
    }

    fn owner(&self, x: i32) -> usize {
        let layout = self.0.as_ref().unwrap().cfg.layout();
        let chunk = BlockPos::new(x, Y, Z).chunk();
        layout.shard_of(chunk).unwrap().index()
    }

    fn block(&self, x: i32, y: i32, z: i32) -> BlockState {
        let pos = BlockPos::new(x, y, z);
        let cluster = self.0.as_ref().unwrap();
        match cluster.shards[self.owner(x)].chunks.get(pos.chunk()) {
            Some(chunk) => chunk.get(pos),
            None => cluster.untouched.chunk(pos.chunk(), &cluster.cfg).get(pos),
        }
    }

    /// Changes a block in the next tick, wherever it is.
    fn set(&mut self, x: i32, y: i32, state: BlockState) {
        let change = Mail::SetBlock {
            pos: BlockPos::new(x, y, Z),
            expected: self.block(x, y, Z),
            new: state,
            cause: IntentCause::PlayerEdit,
        };
        let owner = self.owner(x);
        self.cluster().mail[owner].push(change);
    }

    fn shoot(&mut self, x: f64, vel: DVec3) -> EntityId {
        let id = EntityId::new(ShardId(200), 1).unwrap();
        let pos = DVec3::new(x, GROUND + 5.0, f64::from(Z) + 0.5);
        let kinds = &self.cluster().gameplay.kinds;
        let mut arrow = Entity::new(id, EntityKind::Arrow, pos, kinds);
        arrow.vel = vel;
        let owner = self.owner(x as i32);
        self.cluster().mail[owner].push(Mail::Entity(Box::new(arrow)));
        id
    }

    fn run(&mut self, ticks: u64) {
        for _ in 0..ticks {
            tick(&mut self.0, Vec::new());
        }
    }

    /// Everything that is not in the air or under the surface, near the border.
    fn surface(&self) -> Vec<BlockState> {
        (EAST - 20..EAST + 20)
            .flat_map(|x| (Z - 12..Z + 12).map(move |z| (x, z)))
            .map(|(x, z)| self.block(x, Y, z))
            .collect()
    }

    /// The position of the entity and the shards that hold it.
    fn find(&self, id: EntityId) -> (Option<DVec3>, usize) {
        let cluster = self.0.as_ref().unwrap();
        let stored = cluster.shards.iter().flat_map(|shard| {
            let positions = shard.chunks.positions();
            positions.filter_map(|pos| shard.chunks.get(pos)?.entities.get(&id))
        });
        let sent = cluster.mail.iter().flatten().filter_map(|mail| match mail {
            Mail::Entity(entity) if entity.id == id => Some(&**entity),
            _ => None,
        });
        let found: Vec<DVec3> = stored.chain(sent).map(|e| e.pos).collect();
        (found.first().copied(), found.len())
    }
}

#[test]
fn a_signal_crosses_a_border_one_tick_late_and_goes_out_again() {
    let mut worlds = World::both();
    for world in &mut worlds {
        for x in EAST - 6..EAST + 6 {
            world.set(x, Y, BlockState::wire(0));
        }
        world.run(5);
        world.set(EAST - 7, Y, BlockState::SIGNAL_SOURCE);
    }
    let powers = |world: &World| -> Vec<Option<u8>> {
        let wires = EAST - 6..EAST + 6;
        wires.map(|x| world.block(x, Y, Z).wire_power()).collect()
    };
    let lit: Vec<_> = (4..=15).rev().map(Some).collect();
    let [sharded, single] = &mut worlds;
    while powers(single) != lit {
        single.run(1);
        sharded.run(1);
        assert!(single.cluster().now < Tick(20), "{:?}", powers(single));
    }
    sharded.run(1);
    assert_eq!(powers(sharded), lit);

    for world in &mut worlds {
        world.set(EAST - 7, Y, BlockState::AIR);
        world.run(5);
        assert_eq!(powers(world), [Some(0); 12]);
    }
}

#[test]
fn water_spreads_across_a_border_as_if_there_was_none() {
    for source in [EAST - 3, EAST - 1, EAST, EAST + 2] {
        let [sharded, single] = World::both().map(|mut world| {
            world.set(source, Y, BlockState::water(0));
            world.run(80);
            world.surface()
        });
        assert!(sharded == single, "from {source}");
        let wet = single.iter().filter(|state| state.fluid().is_some());
        assert!(wet.count() > 100);
    }
}

#[test]
fn sand_falls_and_lands() {
    let mut world = World::new(3, Mode::Sequential);
    world.set(EAST, Y + 10, BlockState::SAND);
    world.run(8);
    assert_eq!(world.block(EAST, Y + 10, Z), BlockState::AIR);
    world.run(40);
    assert_eq!(world.block(EAST, Y, Z), BlockState::SAND);
}

#[test]
fn powered_tnt_blows_up_both_sides_of_a_border() {
    let mut world = World::new(3, Mode::Sequential);
    for x in [EAST - 4, EAST + 3] {
        for y in Y..Y + 2 {
            world.set(x, y, BlockState::OAK_PLANKS);
        }
    }
    world.set(EAST - 1, Y, BlockState::TNT);
    world.set(EAST - 2, Y, BlockState::wire(0));
    world.set(EAST - 3, Y, BlockState::SIGNAL_SOURCE);
    world.run(5);
    assert_eq!(world.block(EAST - 1, Y, Z), BlockState::AIR, "primed");
    assert_eq!(world.block(EAST, Y - 1, Z), BlockState::SAND);
    world.run(90);
    for x in [EAST - 1, EAST] {
        assert_eq!(world.block(x, Y - 1, Z), BlockState::AIR, "{x}");
    }
    assert_eq!(world.block(EAST + 20, Y - 1, Z), BlockState::GRASS_BLOCK);
}

#[test]
fn an_arrow_is_always_in_one_shard_and_flies_on_behind_a_border() {
    let [sharded, single] = World::both().map(|mut world| {
        let id = world.shoot(f64::from(EAST) - 20.0, DVec3::new(2.5, 0.3, 0.0));
        let mut path = Vec::new();
        for _ in 0..60 {
            world.run(1);
            let (pos, count) = world.find(id);
            assert_eq!(count, 1, "after {path:?}");
            path.push(pos.unwrap());
        }
        path
    });
    assert_eq!(sharded, single);
    assert!(single[59].x > f64::from(EAST) + 5.0);
    assert_eq!(single[58], single[59], "it got stuck");
}

#[test]
fn arrows_stop_at_the_edge_of_the_world() {
    let mut world = World::new(3, Mode::Sequential);
    let id = world.shoot(5.0, DVec3::new(-3.0, 0.5, 0.0));
    world.run(60);
    let (pos, count) = world.find(id);
    assert_eq!(count, 1);
    assert_eq!(pos.unwrap().x, 0.0);
}

#[test]
fn nothing_stays_loaded_where_nothing_changed() {
    let mut world = World::new(3, Mode::Sequential);
    let id = world.shoot(f64::from(EAST) - 20.0, DVec3::new(2.5, 0.3, 0.0));
    world.run(30);
    assert_eq!(world.find(id).1, 1);
    world.run(1300);
    assert_eq!(world.find(id).1, 0, "stuck arrows do not last");
    let cluster = world.cluster();
    assert!(cluster.shards.iter().all(|shard| shard.chunks.is_empty()));
    assert!(cluster.take_unsaved(9).is_empty());
}

#[test]
fn threads_do_not_change_what_happens() {
    let [parallel, sequential] = [Mode::Parallel, Mode::Sequential].map(|mode| {
        let mut world = World::new(3, mode);
        for i in 0..8 {
            world.set(EAST - 60 + 16 * i, Y + 3, BlockState::SAND);
            world.set(EAST - 60 + 16 * i, Y, BlockState::water(0));
            world.set(EAST - 55 + 16 * i, Y, BlockState::TNT);
            world.set(EAST - 54 + 16 * i, Y, BlockState::wire(0));
            world.set(EAST - 53 + 16 * i, Y, BlockState::SIGNAL_SOURCE);
        }
        world.run(150);
        world
    });
    assert_same_state(&parallel.0.unwrap(), &sequential.0.unwrap());
}

#[test]
fn water_goes_on_flowing_after_a_restart() {
    let mut world = World::new(3, Mode::Sequential);
    world.set(EAST - 1, Y, BlockState::water(0));
    world.run(12);
    let mut restarted = World::new(3, Mode::Sequential);
    let old = world.cluster();
    let chunks: Vec<_> = old
        .take_unsaved(usize::MAX)
        .iter()
        .map(|saved| {
            let shard = old.cfg.layout().shard_of(saved.pos).unwrap();
            let chunk = old.shards[shard.index()].chunks.get(saved.pos).unwrap();
            chunk.copy_blocks_to(saved.pos)
        })
        .collect();
    restarted.cluster().load(chunks);
    assert!(world.surface() == restarted.surface());
    world.run(80);
    restarted.run(80);
    assert!(world.surface() == restarted.surface());
}

/// Alice at the spawn, watching the chunk she is in and the one in the west.
fn with_alice(grid: i32) -> World {
    let mut world = World::new(grid, Mode::Sequential);
    tick(&mut world.0, vec![(ALICE, Input::Join(profile(ALICE)))]);
    let center = world.cluster().spawn.chunk();
    let watch = |dx| Input::Act(Action::Watch(center.offset(dx, 0)));
    let watches = (-2..=2).map(|dx| (ALICE, watch(dx))).collect();
    tick(&mut world.0, watches);
    world
}

fn act(world: &mut World, action: Action) -> Vec<Update> {
    let mut report = tick(&mut world.0, vec![(ALICE, Input::Act(action))]);
    report.updates.pop().map_or(Vec::new(), |(_, told)| told)
}

#[test]
fn players_see_the_arrows_they_shoot() {
    let mut world = with_alice(3);
    for power in [0.0, -1.0, 1.1, f64::NAN] {
        assert_eq!(act(&mut world, Action::Shoot { power }), []);
    }
    // She looks west.
    let told = act(&mut world, Action::Shoot { power: 1.0 });
    let [Update::EntityAppeared(arrow)] = &told[..] else {
        panic!("{told:?}");
    };
    assert_eq!(arrow.kind, EntityKind::Arrow);
    assert!(arrow.vel.x < -2.5, "{arrow:?}");
    let told = tick(&mut world.0, Vec::new()).updates.pop().unwrap().1;
    assert!(
        matches!(told[..], [Update::EntityMoved { id, pos, .. }] if id == arrow.id && pos.x < arrow.pos.x),
        "{told:?}"
    );
}

#[test]
fn a_lighter_primes_tnt_and_burns_other_blocks() {
    let mut world = with_alice(3);
    let Pose { pos, .. } = world.cluster().spawn;
    let at = |dx, y| BlockPos::new(pos.x as i32 + dx, y, pos.z as i32);
    let tnt = at(2, Y);
    let place = Action::SetBlock {
        pos: tnt,
        state: BlockState::TNT,
        sequence: 1,
    };
    act(&mut world, place);
    let ignite = |pos, beside| Action::Ignite {
        pos,
        beside,
        sequence: 2,
    };
    let told = act(&mut world, ignite(tnt, at(2, Y + 1)));
    assert!(told.contains(&Update::BlockChanged {
        pos: tnt,
        state: BlockState::AIR
    }));
    assert!(told.contains(&Update::BlockRequestDone { sequence: 2 }));
    let is_tnt = |update: &Update| matches!(update, Update::EntityAppeared(e) if e.kind == EntityKind::PrimedTnt);
    assert!(told.iter().any(is_tnt));

    let told = act(&mut world, ignite(at(-2, Y - 1), at(-2, Y)));
    assert!(told.contains(&Update::BlockChanged {
        pos: at(-2, Y),
        state: BlockState::FIRE
    }));
}

#[test]
fn wire_needs_ground() {
    let mut world = with_alice(3);
    let x = world.cluster().spawn.pos.x as i32 + 2;
    let z = world.cluster().spawn.pos.z as i32;
    let set = |y, state| Action::SetBlock {
        pos: BlockPos::new(x, y, z),
        state,
        sequence: 0,
    };
    act(&mut world, set(Y + 1, BlockState::wire(0)));
    assert_eq!(world.block(x, Y + 1, z), BlockState::AIR);
    act(&mut world, set(Y, BlockState::wire(0)));
    assert_eq!(world.block(x, Y, z), BlockState::wire(0));
    act(&mut world, set(Y - 1, BlockState::AIR));
    assert_eq!(world.block(x, Y, z), BlockState::AIR);
}

#[test]
fn players_are_told_the_weather_where_they_are() {
    let mut world = with_alice(3);
    let DVec3 { x, z, .. } = world.cluster().spawn.pos;
    let (mut rained, mut thundered, mut cleared) = (false, false, false);
    // Weather changes slowly, so looks at single ticks far apart.
    for i in 1..400 {
        let now = Tick(i * 6000);
        world.cluster().now = Tick(now.0 - 1);
        let sample = world.cluster().weather.sample_exact(x, z, now);
        let report = tick(&mut world.0, Vec::new());
        let told = report.updates.into_iter().flat_map(|(_, told)| told);
        for update in told {
            let Update::Weather(Weather { rain, thunder }) = update else {
                continue;
            };
            assert_eq!(rain, sample.rain as f32);
            assert_eq!(thunder, sample.thunder as f32);
            thundered |= thunder > 0.0;
            cleared |= rained && rain == 0.0;
            rained |= rain > 0.5;
        }
    }
    assert!(rained && thundered && cleared);
}

#[test]
fn a_bow_cannot_shoot_every_tick() {
    let mut world = with_alice(3);
    let arrows = (0..9).filter(|_| {
        let told = act(&mut world, Action::Shoot { power: 1.0 });
        told.iter()
            .any(|update| matches!(update, Update::EntityAppeared(_)))
    });
    assert_eq!(arrows.count(), 3);
}

#[test]
fn a_wire_ignites_tnt_behind_a_border() {
    let mut world = World::new(3, Mode::Sequential);
    world.set(EAST, Y, BlockState::TNT);
    world.set(EAST - 1, Y, BlockState::wire(0));
    world.set(EAST - 2, Y, BlockState::wire(0));
    world.run(5);
    assert_eq!(world.block(EAST, Y, Z), BlockState::TNT);
    world.set(EAST - 3, Y, BlockState::SIGNAL_SOURCE);
    world.run(6);
    assert_eq!(world.block(EAST, Y, Z), BlockState::AIR);
}

#[test]
fn blocks_can_be_placed_into_water() {
    let mut world = with_alice(3);
    let Pose { pos, .. } = world.cluster().spawn;
    let (x, z) = (pos.x as i32 + 2, pos.z as i32);
    for state in [BlockState::water(0), BlockState::STONE] {
        let place = Action::SetBlock {
            pos: BlockPos::new(x, Y, z),
            state,
            sequence: 0,
        };
        act(&mut world, place);
        assert_eq!(world.block(x, Y, z), state);
    }
}

#[test]
fn what_falls_when_the_world_stops_is_saved_as_a_block() {
    let count = |world: &World| {
        let sand = |&y: &i32| world.block(EAST, y, Z) == BlockState::SAND;
        (Y..Y + 11).filter(sand).count()
    };
    let mut world = World::new(3, Mode::Sequential);
    world.set(EAST, Y + 10, BlockState::SAND);
    world.run(8);
    assert_eq!(count(&world), 0, "it is falling");
    world.cluster().take_unsaved(usize::MAX);
    world.cluster().settle_entities();
    assert_eq!(count(&world), 1);
    assert_eq!(world.cluster().take_unsaved(usize::MAX).len(), 1);

    let owner = world.owner(EAST);
    let pos = BlockPos::new(EAST, Y, Z).chunk();
    let chunk = world.cluster().shards[owner].chunks.get(pos).unwrap();
    let chunk = chunk.copy_blocks_to(pos);
    let mut restarted = World::new(3, Mode::Sequential);
    restarted.cluster().load([chunk]);
    restarted.run(80);
    assert_eq!(restarted.block(EAST, Y, Z), BlockState::SAND, "it fell on");
}
