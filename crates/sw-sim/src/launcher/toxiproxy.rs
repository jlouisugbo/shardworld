//! `--impair=toxiproxy`: one local proxy per link, with the link class's profile as toxics.

use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sw_core::ValidatedConfig;
use sw_net::{
    HostPort, LauncherConfig, LinkProfile, NetConfig, PortPlan, ProxyEntry, ProxyMap, Topology,
};
use sw_proto::ActorId;

use super::error::{IoContext, LauncherError};
use super::process::terminate;
use super::run_dir::RunDir;

const STATE: &str = "toxiproxy.json";
const PROXIES: &str = "proxies.json";
/// The port plan reserves 8000..=8999 for proxies.
const MAX_PROXIES: usize = 1000;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// What `sw down` has to clean up.
#[derive(Serialize, Deserialize)]
struct ToxiproxyState {
    api: String,
    /// Set if we started the server rather than finding one.
    server_pid: Option<u32>,
    proxies: Vec<String>,
}

pub(super) fn setup(
    run_dir: &RunDir,
    plan: &PortPlan,
    topo: &Topology,
    net: &NetConfig,
    cfg: &LauncherConfig,
) -> Result<(), LauncherError> {
    if topo.links.len() > MAX_PROXIES {
        return Err(LauncherError::Toxiproxy(format!(
            "{} links need more than the {MAX_PROXIES} reserved proxy ports",
            topo.links.len()
        )));
    }
    let api = Api::new(&plan.toxiproxy_api());
    let found = api.is_reachable();
    let server_pid = if found {
        None
    } else {
        Some(spawn_server(cfg, &plan.toxiproxy_api())?)
    };
    // Written before anything can fail, so that a teardown always finds the server.
    let state = ToxiproxyState {
        api: api.base.clone(),
        server_pid,
        proxies: topo
            .links
            .iter()
            .map(|&(low, high, _)| proxy_name(low, high))
            .collect(),
    };
    run_dir.write_json(STATE, &state)?;
    api.wait_reachable(cfg)?;

    let mut map = ProxyMap::default();
    for (&(low, high, class), port) in topo.links.iter().zip(plan.toxiproxy_proxy_base()..) {
        let name = proxy_name(low, high);
        api.create_proxy(&name, port, &plan.listen_addr(high, class)?)?;
        api.set_profile(&name, &net.profile_for_class(class)?)?;
        map.entries.push(ProxyEntry {
            low,
            high,
            port,
            class,
        });
    }
    if map.entries.len() < topo.links.len() {
        return Err(LauncherError::Toxiproxy("proxy_base is too high".into()));
    }
    run_dir.write_json(PROXIES, &map)
}

/// Removes this run's proxies, and the server if this run started it.
pub(super) fn teardown(run_dir: &RunDir, cfg: &LauncherConfig) -> Result<(), LauncherError> {
    let Some(state) = run_dir.read_json::<ToxiproxyState>(STATE)? else {
        return Ok(());
    };
    let api = Api::at(state.api);
    if api.is_reachable() {
        for name in &state.proxies {
            api.delete_proxy(name)?;
        }
    }
    if let Some(pid) = state.server_pid {
        terminate(
            &[pid],
            "toxiproxy",
            Duration::from_millis(cfg.stop_timeout_ms),
            Duration::from_millis(cfg.poll_ms),
        )?;
    }
    run_dir.remove(STATE)
}

/// Gives one link of a running cluster another profile.
pub fn impair(
    root: &Path,
    run_id: Option<&str>,
    link: &str,
    profile: &str,
    validated: &ValidatedConfig,
) -> Result<(), LauncherError> {
    let profile = NetConfig::from_validated(validated)?.profile(profile)?;
    let run_dir = RunDir::find(root, run_id)?;
    let state: ToxiproxyState = run_dir
        .read_json(STATE)?
        .ok_or_else(|| LauncherError::Toxiproxy("the run does not use it".to_string()))?;
    let name = parse_link(link)?;
    if !state.proxies.contains(&name) {
        return Err(LauncherError::Toxiproxy(format!("no link {name}")));
    }
    Api::at(state.api).set_profile(&name, &profile)
}

/// Accepts the two ends in either order.
fn parse_link(link: &str) -> Result<String, LauncherError> {
    let ends = link.split_once('-').and_then(|(a, b)| {
        let a: ActorId = a.parse().ok()?;
        let b: ActorId = b.parse().ok()?;
        Some((a.min(b), a.max(b)))
    });
    match ends {
        Some((low, high)) => Ok(proxy_name(low, high)),
        None => Err(LauncherError::Toxiproxy(format!(
            "bad link {link:?}; expected for example S0-S1"
        ))),
    }
}

fn proxy_name(low: ActorId, high: ActorId) -> String {
    format!("{low}-{high}")
}

fn spawn_server(cfg: &LauncherConfig, api: &HostPort) -> Result<u32, LauncherError> {
    let addr = api.resolve()?;
    let child = Command::new(&cfg.toxiproxy_bin)
        .args(["-host", &addr.ip().to_string()])
        .args(["-port", &addr.port().to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .context(|| format!("start {}", cfg.toxiproxy_bin))?;
    Ok(child.id())
}

/// Toxics have millisecond resolution; bandwidth is in KB/s.
fn toxics(profile: &LinkProfile) -> Vec<Value> {
    let mut toxics = Vec::new();
    for stream in ["upstream", "downstream"] {
        toxics.push(json!({
            "name": format!("latency_{stream}"),
            "type": "latency",
            "stream": stream,
            "attributes": {
                "latency": profile.base_ms.round() as i64,
                "jitter": profile.jitter_ms.round() as i64,
            },
        }));
        if profile.bandwidth_mbit > 0.0 {
            toxics.push(json!({
                "name": format!("bandwidth_{stream}"),
                "type": "bandwidth",
                "stream": stream,
                "attributes": { "rate": (profile.bandwidth_mbit * 1000.0 / 8.0).round() as i64 },
            }));
        }
    }
    toxics
}

struct Api {
    base: String,
    agent: ureq::Agent,
}

impl Api {
    fn new(addr: &HostPort) -> Self {
        Self::at(format!("http://{addr}/proxies"))
    }

    fn at(base: String) -> Self {
        let agent = ureq::AgentBuilder::new().timeout(REQUEST_TIMEOUT).build();
        Self { base, agent }
    }

    fn is_reachable(&self) -> bool {
        self.agent.get(&self.base).call().is_ok()
    }

    fn wait_reachable(&self, cfg: &LauncherConfig) -> Result<(), LauncherError> {
        let deadline = Instant::now() + Duration::from_millis(cfg.health_timeout_ms);
        while !self.is_reachable() {
            if Instant::now() >= deadline {
                return Err(LauncherError::Toxiproxy(format!(
                    "{} does not answer",
                    self.base
                )));
            }
            thread::sleep(Duration::from_millis(cfg.poll_ms));
        }
        Ok(())
    }

    fn post(&self, url: &str, body: &Value) -> Result<(), LauncherError> {
        self.agent
            .post(url)
            .set("Content-Type", "application/json")
            .send_string(&body.to_string())
            .map(drop)
            .map_err(|e| match e {
                ureq::Error::Status(code, response) => {
                    let detail = response.into_string().unwrap_or_default();
                    LauncherError::Toxiproxy(format!("POST {url}: {code} {}", detail.trim()))
                }
                ureq::Error::Transport(e) => LauncherError::Toxiproxy(e.to_string()),
            })
    }

    /// Deleting something that does not exist is fine.
    fn delete(&self, url: &str) -> Result<(), LauncherError> {
        match self.agent.delete(url).call() {
            Ok(_) | Err(ureq::Error::Status(404, _)) => Ok(()),
            Err(e) => Err(LauncherError::Toxiproxy(e.to_string())),
        }
    }

    fn delete_proxy(&self, name: &str) -> Result<(), LauncherError> {
        self.delete(&format!("{}/{name}", self.base))
    }

    /// Replaces a proxy of the same name left over from a crashed run.
    fn create_proxy(
        &self,
        name: &str,
        port: u16,
        upstream: &HostPort,
    ) -> Result<(), LauncherError> {
        self.delete_proxy(name)?;
        let body = json!({
            "name": name,
            "listen": HostPort::loopback(port).to_string(),
            "upstream": upstream.to_string(),
            "enabled": true,
        });
        self.post(&self.base, &body)
    }

    fn set_profile(&self, proxy: &str, profile: &LinkProfile) -> Result<(), LauncherError> {
        let toxics_url = format!("{}/{proxy}/toxics", self.base);
        for kind in ["latency", "bandwidth"] {
            for stream in ["upstream", "downstream"] {
                self.delete(&format!("{toxics_url}/{kind}_{stream}"))?;
            }
        }
        for toxic in toxics(profile) {
            self.post(&toxics_url, &toxic)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_named_low_to_high_whatever_the_input_order_and_case() {
        assert_eq!(parse_link("S0-S1").unwrap(), "S0-S1");
        assert_eq!(parse_link("s1-s0").unwrap(), "S0-S1");
        assert_eq!(parse_link("coord-g0").unwrap(), "G0-coord");
        for bad in ["", "S0", "S0-", "S0-X9", "S0/S1"] {
            assert!(parse_link(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_profile_becomes_latency_both_ways_and_an_optional_rate() {
        let mut profile = LinkProfile {
            base_ms: 15.0,
            jitter_ms: 5.0,
            bandwidth_mbit: 0.0,
            loss: 0.0,
            reorder_prob: 0.0,
            reorder_window_ms: 0.0,
        };
        let streams = |toxics: &[Value]| -> Vec<String> {
            toxics.iter().map(|t| t["name"].to_string()).collect()
        };
        let latency = toxics(&profile);
        assert_eq!(
            streams(&latency),
            ["\"latency_upstream\"", "\"latency_downstream\""]
        );
        let expected = json!({ "latency": 15, "jitter": 5 });
        assert!(latency.iter().all(|t| t["attributes"] == expected));

        profile.bandwidth_mbit = 1000.0;
        let limited = toxics(&profile);
        assert_eq!(limited.len(), 4);
        assert_eq!(limited[1]["attributes"], json!({ "rate": 125_000 }));
    }
}
