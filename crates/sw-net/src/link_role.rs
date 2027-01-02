//! The stand-in every role runs until P5–P7: real links, no world.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use serde::{Deserialize, Serialize};
use sw_core::ValidatedConfig;
use sw_proto::{ActorId, Control, Envelope, Msg};

use crate::config::{LauncherConfig, NetConfig};
use crate::endpoint::Endpoint;
use crate::error::NetError;
use crate::metrics_http::{HttpReply, MetricsHttp, MetricsRegistry, http_request};
use crate::port_plan::{HostPort, PortPlan};
use crate::proxies::ProxyMap;
use crate::tcp::{TcpConfig, TcpEndpointBuilder};
use crate::topology::topology;

pub struct LinkRoleOpts {
    pub me: ActorId,
    pub ports: PortPlan,
    pub validated: ValidatedConfig,
    pub run_dir: Option<PathBuf>,
}

/// Answer of `POST /ping-all`: every link once, measured by the side that dials it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PingAllResult {
    pub links: Vec<LinkRtt>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LinkRtt {
    pub from: ActorId,
    pub to: ActorId,
    pub mean_rtt_us: u64,
}

enum Command {
    MeasureLinks(Sender<Vec<LinkRtt>>),
    Stop,
}

pub fn run_link_role(opts: &LinkRoleOpts) -> Result<(), NetError> {
    let cfg = &opts.validated;
    let launcher = LauncherConfig::from_validated(cfg)?;
    let net = NetConfig::from_validated(cfg)?;
    let gateways = u8::try_from(cfg.run.gateways)
        .map_err(|_| NetError::Config("run.gateways must fit in a u8".to_string()))?;
    let topo = topology(cfg.layout(), gateways);

    let mut actors: Vec<ActorId> = topo.links.iter().flat_map(|&(a, b, _)| [a, b]).collect();
    actors.sort();
    actors.dedup();
    if !actors.contains(&opts.me) {
        return Err(NetError::Config(format!(
            "{} is not part of the configured layout",
            opts.me
        )));
    }

    let mut builder = TcpEndpointBuilder::new(
        opts.me,
        opts.ports.clone(),
        topo,
        TcpConfig::from_validated(cfg)?,
    );
    if let Some(run_dir) = &opts.run_dir
        && let Some(proxy_map) = ProxyMap::load(run_dir)?
    {
        builder = builder.with_proxy_ports(proxy_map.ports_by_link());
    }
    let endpoint = builder.connect_all(Duration::from_millis(launcher.health_timeout_ms))?;

    let metrics = MetricsRegistry::new();
    metrics.set("role", opts.me.to_string());
    let (commands_tx, commands) = unbounded();
    let ping_timeout = Duration::from_millis(launcher.ping_timeout_ms);
    let others = if opts.me == ActorId::Coordinator {
        let others = actors.into_iter().filter(|&actor| actor != opts.me);
        Some(
            others
                .map(|a| opts.ports.metrics_addr(a))
                .collect::<Result<Vec<_>, _>>()?,
        )
    } else {
        None
    };
    let _http = MetricsHttp::spawn(
        opts.ports.metrics_addr(opts.me)?.resolve()?,
        metrics.clone(),
        Duration::from_millis(net.connect_timeout_ms),
        move |path| handle_post(path, &commands_tx, others.as_deref(), ping_timeout),
    )?;

    let mut role = LinkRole {
        audit: SeqAudit::create(opts)?,
        endpoint,
        metrics,
        samples: launcher.ping_samples,
        measurement: None,
    };
    role.run(&commands)
}

/// `others` holds the other actors' metrics addresses, on the coordinator only.
fn handle_post(
    path: &str,
    commands: &Sender<Command>,
    others: Option<&[HostPort]>,
    timeout: Duration,
) -> Option<HttpReply> {
    match (path, others) {
        ("/ping-links", _) => Some(reply_json(measure_own_links(commands, timeout))),
        ("/ping-all", Some(others)) => Some(reply_json(measure_all_links(others, timeout))),
        // The link stub has no clock to start; P6 replaces it.
        ("/start", Some(_)) => Some(HttpReply::ok("started")),
        ("/stop", Some(_)) => Some(match commands.send(Command::Stop) {
            Ok(()) => HttpReply::ok("stopping"),
            Err(_) => HttpReply::error("already stopped"),
        }),
        _ => None,
    }
}

fn reply_json(result: Result<PingAllResult, NetError>) -> HttpReply {
    match result.map(|r| serde_json::to_string(&r)) {
        Ok(Ok(json)) => HttpReply::ok(json),
        Ok(Err(e)) => HttpReply::error(e.to_string()),
        Err(e) => HttpReply::error(e.to_string()),
    }
}

fn measure_own_links(
    commands: &Sender<Command>,
    timeout: Duration,
) -> Result<PingAllResult, NetError> {
    let (tx, rx) = bounded(1);
    commands
        .send(Command::MeasureLinks(tx))
        .map_err(|_| NetError::Closed)?;
    let links = rx.recv_timeout(timeout).map_err(|_| NetError::Timeout)?;
    Ok(PingAllResult { links })
}

fn measure_all_links(others: &[HostPort], timeout: Duration) -> Result<PingAllResult, NetError> {
    let mut all = PingAllResult::default();
    for addr in others {
        let reply = http_request(addr.resolve()?, "POST", "/ping-links", timeout)?;
        if reply.status != 200 {
            return Err(NetError::Config(format!(
                "{addr}/ping-links: {}",
                reply.body
            )));
        }
        let part: PingAllResult = serde_json::from_str(&reply.body)
            .map_err(|e| NetError::Config(format!("{addr}/ping-links: {e}")))?;
        all.links.extend(part.links);
    }
    all.links.sort_by_key(|link| (link.from, link.to));
    Ok(all)
}

/// Round trips in progress: one ping in flight per link.
struct Measurement {
    reply: Sender<Vec<LinkRtt>>,
    in_flight: BTreeMap<ActorId, Probe>,
    done: Vec<LinkRtt>,
}

struct Probe {
    nonce: u64,
    sent: Instant,
    total: Duration,
}

struct LinkRole {
    endpoint: Endpoint,
    metrics: MetricsRegistry,
    audit: SeqAudit,
    samples: u32,
    measurement: Option<Measurement>,
}

impl LinkRole {
    fn run(&mut self, commands: &Receiver<Command>) -> Result<(), NetError> {
        const COMMAND_POLL: Duration = Duration::from_millis(5);
        loop {
            if let Some(env) = self.endpoint.recv_envelope(COMMAND_POLL)? {
                self.audit.record("recv", env.from, env.seq)?;
                if self.handle(&env)? {
                    return Ok(());
                }
            }
            for command in commands.try_iter() {
                match command {
                    Command::MeasureLinks(reply) => self.start_measurement(reply)?,
                    Command::Stop => {
                        for peer in self.endpoint.peers().collect::<Vec<_>>() {
                            self.send(peer, Control::Stop)?;
                        }
                        return Ok(());
                    }
                }
            }
            self.publish_metrics();
        }
    }

    /// Returns true when told to stop.
    fn handle(&mut self, env: &Envelope) -> Result<bool, NetError> {
        for msg in &env.msgs {
            match msg {
                Msg::Control(Control::Ping { nonce, sent_ns }) => {
                    let (nonce, sent_ns) = (*nonce, *sent_ns);
                    self.send(env.from, Control::Pong { nonce, sent_ns })?;
                }
                Msg::Control(Control::Pong { nonce, .. }) => self.on_pong(env.from, *nonce)?,
                Msg::Control(Control::Stop) => return Ok(true),
                _ => {}
            }
        }
        Ok(false)
    }

    fn send(&mut self, to: ActorId, control: Control) -> Result<(), NetError> {
        let seq = self
            .endpoint
            .send_envelope(to, 0, vec![Msg::Control(control)])?;
        self.audit.record("send", to, seq)
    }

    fn start_measurement(&mut self, reply: Sender<Vec<LinkRtt>>) -> Result<(), NetError> {
        let me = self.endpoint.me();
        let dialed: Vec<ActorId> = self.endpoint.peers().filter(|&peer| peer > me).collect();
        self.measurement = Some(Measurement {
            reply,
            in_flight: BTreeMap::new(),
            done: Vec::new(),
        });
        for &peer in &dialed {
            self.probe(peer, 0, Duration::ZERO)?;
        }
        self.finish_measurement();
        Ok(())
    }

    fn probe(&mut self, peer: ActorId, nonce: u64, total: Duration) -> Result<(), NetError> {
        let sent = Instant::now();
        self.send(peer, Control::Ping { nonce, sent_ns: 0 })?;
        if let Some(measurement) = &mut self.measurement {
            let probe = Probe { nonce, sent, total };
            measurement.in_flight.insert(peer, probe);
        }
        Ok(())
    }

    fn on_pong(&mut self, peer: ActorId, nonce: u64) -> Result<(), NetError> {
        let Some(measurement) = &mut self.measurement else {
            return Ok(());
        };
        let Some(probe) = measurement.in_flight.get(&peer) else {
            return Ok(());
        };
        if probe.nonce != nonce {
            return Ok(());
        }
        let total = probe.total + probe.sent.elapsed();
        let samples = nonce + 1;
        if samples < self.samples.into() {
            return self.probe(peer, samples, total);
        }
        measurement.in_flight.remove(&peer);
        measurement.done.push(LinkRtt {
            from: self.endpoint.me(),
            to: peer,
            mean_rtt_us: total.as_micros() as u64 / samples,
        });
        self.finish_measurement();
        Ok(())
    }

    fn finish_measurement(&mut self) {
        if let Some(measurement) = self.measurement.take_if(|m| m.in_flight.is_empty()) {
            // The HTTP side may have timed out and gone.
            let _ = measurement.reply.send(measurement.done);
        }
    }

    fn publish_metrics(&self) {
        let sent = self.endpoint.send_seq_snapshot();
        let received = self.endpoint.recv_seq_snapshot();
        let last = |next: Option<&u64>| next.map_or(0, |n| n - 1).to_string();
        for (peer, stats) in self.endpoint.stats() {
            let set = |what: &str, value: String| {
                self.metrics.set(format!("seq_audit.{what}.{peer}"), value);
            };
            set("sent", last(sent.get(&peer)));
            set("recv", last(received.get(&peer)));
            set("gaps", stats.seq_gaps.to_string());
            set("dups", stats.duplicates_discarded.to_string());
            set("reconnects", stats.reconnects.to_string());
        }
    }
}

/// `runs/<id>/metrics/seq-<actor>.log`: one `send|recv <peer> <seq>` line per envelope.
struct SeqAudit(Option<File>);

impl SeqAudit {
    fn create(opts: &LinkRoleOpts) -> Result<Self, NetError> {
        let Some(run_dir) = &opts.run_dir else {
            return Ok(Self(None));
        };
        let path = run_dir.join("metrics").join(format!("seq-{}.log", opts.me));
        let file = File::create(&path)
            .map_err(|e| NetError::Config(format!("create {}: {e}", path.display())))?;
        Ok(Self(Some(file)))
    }

    fn record(&mut self, what: &str, peer: ActorId, seq: u64) -> Result<(), NetError> {
        if let Some(out) = &mut self.0 {
            // One unbuffered write per line: the log stays complete if the process is killed.
            out.write_all(format!("{what} {peer} {seq}\n").as_bytes())?;
        }
        Ok(())
    }
}
