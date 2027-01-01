//! What players build is still there after the server was stopped or killed.

mod common;

use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Duration;
use std::{env, fs, thread};

use azalea::core::position::{BlockPos, Vec3};
use azalea::prelude::*;
use common::bot::{Bot, GROUND, SPAWN};
use common::{TestServer, test_config, test_world};
use sw_core::{ChunkPos, Config};
use sw_minecraft::saves::{ChunkStore, save_all};
use sw_minecraft::world::ChunkSnapshot;
use sw_world::{BlockState, Chunk};
use tempfile::tempdir;
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep, timeout};

/// The server as its users run it.
struct Process {
    child: Child,
    address: SocketAddr,
}

impl Process {
    fn start(dir: &Path) -> Self {
        let mut child = Self::command(dir).stdout(Stdio::piped()).spawn().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        let address = output
            .by_ref()
            .map(Result::unwrap)
            .find_map(|line| Some(line.split_once("address=")?.1.parse().unwrap()))
            .expect("the server should start");
        // It must not block on a full pipe.
        thread::spawn(move || output.for_each(drop));
        Self { child, address }
    }

    fn command(dir: &Path) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sw-minecraft"));
        command
            .args(["--listen", "127.0.0.1:0", "--world"])
            .arg(dir)
            .env("NO_COLOR", "1")
            .env("RUST_LOG", "info");
        command
    }

    async fn terminate(mut self) -> ExitStatus {
        let pid = self.child.id().to_string();
        let sent = Command::new("kill").args(["-TERM", &pid]).status();
        assert!(sent.unwrap().success());
        let exited = async {
            loop {
                if let Some(status) = self.child.try_wait().unwrap() {
                    return status;
                }
                sleep(Duration::from_millis(20)).await;
            }
        };
        timeout(Duration::from_secs(10), exited)
            .await
            .expect("the server should stop")
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Places stone in one shard and breaks grass in another, and waits until the server has done it.
async fn build(bot: &Bot) {
    bot.glide_to(Vec3::new(1557.5, GROUND, SPAWN.z));
    for x in (1538..1556).rev().step_by(3) {
        bot.glide_to(Vec3::new(f64::from(x) + 0.5, GROUND, SPAWN.z));
        bot.client.wait_ticks(1).await;
    }
    bot.place_on(BlockPos::new(1540, -61, 2307), ItemKind::Stone, 1);
    bot.break_block(BlockPos::new(1534, -61, 2304), 2);
    bot.wait_until("the changes", is_built).await;
}

fn is_built(bot: &Bot) -> bool {
    bot.block(1540, -60, 2307) == Some(BlockKind::Stone)
        && bot.block(1534, -61, 2304) == Some(BlockKind::Air)
}

#[tokio::test(flavor = "local")]
async fn blocks_survive_a_restart_after_sigterm() {
    let dir = tempdir().unwrap();
    let server = Process::start(dir.path());
    let bot = Bot::join_at(server.address, "Builder").await;
    assert!(!is_built(&bot));
    build(&bot).await;

    let second = Process::command(dir.path()).output().unwrap();
    assert!(!second.status.success());
    let error = String::from_utf8(second.stderr).unwrap();
    assert!(error.contains("another server is using"), "{error}");

    assert!(server.terminate().await.success());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);

    let server = Process::start(dir.path());
    let visitor = Bot::join_at(server.address, "Visitor").await;
    visitor.wait_until("the saved blocks", is_built).await;
    assert!(server.terminate().await.success());
}

#[tokio::test(flavor = "local")]
async fn a_failed_final_save_is_reported() {
    let dir = tempdir().unwrap();
    let server = Process::start(dir.path());
    let bot = Bot::join_at(server.address, "Builder").await;
    build(&bot).await;
    fs::create_dir(dir.path().join("96.144.chunk-tmp")).unwrap();
    assert_eq!(server.terminate().await.code(), Some(1));
}

#[test]
fn the_server_does_not_start_with_a_damaged_file() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("96.144.chunk");
    fs::write(&file, b"oops").unwrap();
    let output = Process::command(dir.path()).output().unwrap();
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains(file.to_str().unwrap()), "{error}");
    assert_eq!(fs::read(file).unwrap(), b"oops");
}

#[tokio::test(flavor = "local")]
async fn changes_are_saved_while_the_server_runs_and_after_failures() {
    let dir = tempdir().unwrap();
    let interval = Duration::from_millis(200);
    let server = TestServer::start_in(dir.path(), test_config(), test_world(), interval).await;
    let bot = Bot::join(&server, "Builder").await;
    let obstacle = dir.path().join("96.144.chunk-tmp");
    fs::create_dir(&obstacle).unwrap();
    build(&bot).await;

    let until_there = async |name: &str| {
        let start = Instant::now();
        while !dir.path().join(name).exists() {
            assert!(start.elapsed() < Duration::from_secs(10), "no {name}");
            sleep(Duration::from_millis(20)).await;
        }
    };
    until_there("95.144.chunk").await;
    sleep(3 * interval).await;
    assert!(!dir.path().join("96.144.chunk").exists());
    fs::remove_dir(obstacle).unwrap();
    until_there("96.144.chunk").await;
    server.stop().await;
}

#[tokio::test(flavor = "local")]
async fn blocks_survive_a_change_of_the_shard_grid() {
    let dir = tempdir().unwrap();
    let interval = Duration::from_secs(30);
    let server = TestServer::start_in(dir.path(), test_config(), test_world(), interval).await;
    build(&Bot::join(&server, "Builder").await).await;
    server.stop().await;

    let mut single = test_world();
    single.shard.grid_w = 1;
    single.shard.grid_h = 1;
    single.shard.size_chunks = 288;
    let world = single.clone().validate().unwrap();
    let store_sees = ChunkStore::open(dir.path(), &world).unwrap().1.len();
    assert_eq!(store_sees, 2);

    let server = TestServer::start_in(dir.path(), test_config(), single, interval).await;
    // One shard has no border near the middle, so the spawn is further east.
    let (client, events) = Client::join(Account::offline("Visitor"), server.address.to_string())
        .await
        .unwrap();
    let visitor = Bot { client, events };
    visitor
        .wait_until("the spawn", |bot| bot.block(2304, -61, 2304).is_some())
        .await;
    let mut x = visitor.position().x;
    while x > 1550.0 {
        x -= 3.4;
        visitor.glide_to(Vec3::new(x, GROUND, SPAWN.z));
        visitor.client.wait_ticks(1).await;
    }
    visitor.wait_until("the saved blocks", is_built).await;
    server.stop().await;
}

const KILLED_IN: &str = "SW_TEST_SAVE_UNTIL_KILLED_IN";
const CHUNKS: i32 = 4;

/// Runs itself a second time, as the process that is killed.
#[test]
fn a_server_killed_while_saving_leaves_whole_chunks() {
    let states = [BlockState::DIRT, BlockState::STONE];
    let config = Config::from_toml_str(include_str!("../../config/default.toml")).unwrap();
    let config = config.validate().unwrap();
    if let Some(dir) = env::var_os(KILLED_IN) {
        let (store, _) = ChunkStore::open(Path::new(&dir), &config).unwrap();
        let (batches, inbox) = mpsc::channel(1);
        thread::spawn(move || save_all(&store, inbox));
        for state in states.into_iter().cycle() {
            let chunks = (0..CHUNKS).map(|x| {
                let mut chunk = Chunk::new_empty(ChunkPos::new(x, 0), &config);
                for (x, y, z) in blocks(x) {
                    chunk.set(sw_core::BlockPos::new(x, y, z), state);
                }
                ChunkSnapshot {
                    pos: chunk.pos,
                    sections: chunk.sections().to_vec(),
                }
            });
            batches.blocking_send(chunks.collect()).unwrap();
        }
    }

    let dir = tempdir().unwrap();
    let mut seen = Vec::new();
    for round in 0..40 {
        let name = "a_server_killed_while_saving_leaves_whole_chunks";
        let mut child = Command::new(env::current_exe().unwrap())
            .args([name, "--exact"])
            .env(KILLED_IN, dir.path())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        thread::sleep(Duration::from_millis(150 + 7 * round));
        child.kill().unwrap();
        child.wait().unwrap();

        let (_store, chunks) = ChunkStore::open(dir.path(), &config).unwrap();
        for chunk in &chunks {
            let mut found =
                blocks(chunk.pos.x).map(|(x, y, z)| chunk.get(sw_core::BlockPos::new(x, y, z)));
            let first = found.next().unwrap();
            assert!(states.contains(&first) && found.all(|state| state == first));
            seen.push(first);
        }
    }
    assert!(
        states.iter().all(|state| seen.contains(state)),
        "{}",
        seen.len()
    );
}

/// Every other block, so that the file is large.
fn blocks(chunk_x: i32) -> impl Iterator<Item = (i32, i32, i32)> {
    let all = (-64..320).flat_map(|y| (0..16).flat_map(move |z| (0..16).map(move |x| (x, y, z))));
    all.filter(|(x, y, z)| (x + y + z) % 2 == 0)
        .map(move |(x, y, z)| (16 * chunk_x + x, y, z))
}
